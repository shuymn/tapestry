#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{Chart, Lane, LnMode, NoteKind, TimeUs};
use eval::{AxisDirection, AxisTurn};
use input::{TapEvent, TapObservation};

use crate::adjust_keys::AdjustmentPlan;
use crate::adjustment::{ControlId, Role};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnalogTurn {
    pub negative: bool,
    pub until: TimeUs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScratchInput {
    pub positive: bool,
    pub negative: bool,
    pub analog: Option<AnalogTurn>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Idle,
    Positive,
    Negative,
}

impl ScratchInput {
    pub const NONE: Self = Self {
        positive: false,
        negative: false,
        analog: None,
    };

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn direction(&self, now: TimeUs, auto: [bool; 2]) -> Turn {
        let [auto_positive, auto_negative] = auto;
        let analog = self.analog.filter(|a| a.until > now);
        let analog_negative = analog.is_some_and(|a| a.negative);
        let analog_positive = analog.is_some_and(|a| !a.negative);
        if self.negative || analog_negative || auto_negative {
            Turn::Negative
        } else if self.positive || analog_positive || auto_positive {
            Turn::Positive
        } else {
            Turn::Idle
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScratchDevice {
    positive: u128,
    negative: u128,
    held: u128,
    lost: bool,
    axis: Option<u8>,
    reversed: bool,
    turn: AxisTurn,
}

impl ScratchDevice {
    pub(crate) fn new(plan: &AdjustmentPlan) -> Self {
        let mut positive = 0;
        let mut negative = 0;
        for n in 0..u8::try_from(crate::adjustment::MAX_CONTROLS).unwrap_or(u8::MAX) {
            match plan.roles.get(ControlId(n)) {
                Some(Role::ScratchPositive) => positive |= 1 << n,
                Some(Role::ScratchNegative) => negative |= 1 << n,
                _ => {}
            }
        }
        Self {
            positive,
            negative,
            held: 0,
            lost: false,
            axis: plan.axis(),
            reversed: plan.reversed(),
            turn: AxisTurn::new(plan.scratch()),
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn observe(&mut self, o: &TapObservation) {
        let bit = |n: u8| 1u128.checked_shl(u32::from(n)).unwrap_or(0);
        match o.event {
            TapEvent::Press(n) => self.held |= bit(n),
            TapEvent::Release(n) => self.held &= !bit(n),
            TapEvent::Axis { control, delta, .. } if Some(control) == self.axis => {
                let d = if self.reversed {
                    delta.saturating_neg()
                } else {
                    delta
                };
                if self.turn.pressed().is_some_and(|(_, until)| until < o.at) {
                    let _ = self.turn.release();
                }
                let _ = self.turn.step(d, o.at);
            }
            TapEvent::Lost => self.lost = true,
            TapEvent::Resync { held, verified } => {
                self.held = held;
                self.lost = !verified;
            }
            TapEvent::Axis { .. }
            | TapEvent::Repeat(_)
            | TapEvent::Tick
            | TapEvent::Opened { .. }
            | TapEvent::Fence(_) => {}
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn input(&self) -> ScratchInput {
        if self.lost {
            return ScratchInput::NONE;
        }
        ScratchInput {
            positive: self.held & self.positive != 0,
            negative: self.held & self.negative != 0,
            analog: self.turn.pressed().map(|(d, until)| AnalogTurn {
                negative: d == AxisDirection::Backward,
                until,
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayState {
    pub number: u64,
    pub origin: TimeUs,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PlayStates {
    current: Option<PlayState>,
}

impl PlayStates {
    pub const fn begin(&mut self, origin: TimeUs) -> PlayState {
        let number = match self.current {
            Some(s) => s.number.wrapping_add(1),
            None => 1,
        };
        let s = PlayState { number, origin };
        self.current = Some(s);
        s
    }

    #[must_use]
    pub const fn current(&self) -> Option<PlayState> {
        self.current
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScratchNoteKind {
    Tap,
    LongStart { end: TimeUs, charge: bool },
    LongEnd { charge: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScratchNote {
    pub time: TimeUs,
    pub kind: ScratchNoteKind,
}

#[must_use]
pub fn scratch_notes(chart: &Chart, ln_mode: LnMode) -> Vec<ScratchNote> {
    let charge = ln_mode != LnMode::Ln;
    let mut out = Vec::new();
    for note in chart.lanes.get(Lane::SCRATCH.index()).into_iter().flatten() {
        match note.kind {
            NoteKind::Tap => out.push(ScratchNote {
                time: note.time,
                kind: ScratchNoteKind::Tap,
            }),
            NoteKind::Long { end, .. } => {
                out.push(ScratchNote {
                    time: note.time,
                    kind: ScratchNoteKind::LongStart { end, charge },
                });
                out.push(ScratchNote {
                    time: end,
                    kind: ScratchNoteKind::LongEnd { charge },
                });
            }
            NoteKind::Mine { .. } => {}
        }
    }
    out.sort_by_key(|n| n.time);
    out
}

const REVOLUTION: i64 = 2_160_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TurntableClock {
    number: Option<u64>,
    scratch: i64,
    prev: Option<TimeUs>,
    paused: bool,
}

impl TurntableClock {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn adopt(&mut self, number: u64) {
        if !matches!(self.number, Some(n) if n == number) {
            *self = Self {
                number: Some(number),
                scratch: 0,
                prev: None,
                paused: false,
            };
        }
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn number(&self) -> Option<u64> {
        self.number
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn pause(&mut self, number: u64) {
        if matches!(self.number, Some(n) if n == number) {
            self.paused = true;
            self.prev = None;
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn resume(&mut self, number: u64) {
        if matches!(self.number, Some(n) if n == number) && self.paused {
            self.paused = false;
            self.prev = None;
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn tick(&mut self, now: TimeUs, turn: Turn) {
        if self.paused || self.number.is_none() {
            return;
        }
        if let Some(prev) = self.prev {
            let dt = now.0.saturating_sub(prev.0).max(0);
            let rate = match turn {
                Turn::Idle => -1,
                Turn::Negative => 1,
                Turn::Positive => -3,
            };
            let turned = i128::from(dt) * rate % i128::from(REVOLUTION);
            let turned = i64::try_from(turned).unwrap_or(0);
            self.scratch = (self.scratch + turned).rem_euclid(REVOLUTION);
        }
        self.prev = Some(now);
    }

    #[must_use]
    pub const fn source_sixths(&self) -> i64 {
        self.scratch / 1_000
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn angle(&self) -> i32 {
        i32::try_from((REVOLUTION - self.scratch) % REVOLUTION).unwrap_or(0)
    }
}

const AUTO_HOLD: TimeUs = TimeUs(80_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoplayScratch {
    cursor: usize,
    at: TimeUs,
    positive_until: TimeUs,
    negative_until: TimeUs,
}

impl Default for AutoplayScratch {
    fn default() -> Self {
        Self::NEW
    }
}

impl AutoplayScratch {
    pub const NEW: Self = Self {
        cursor: 0,
        at: TimeUs(i64::MIN),
        positive_until: TimeUs(i64::MIN),
        negative_until: TimeUs(i64::MIN),
    };

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn reset(&mut self) {
        *self = Self::NEW;
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn update(&mut self, notes: &[ScratchNote], t: TimeUs) {
        if t < self.at {
            *self = Self::NEW;
        }
        self.at = t;
        while let Some(note) = notes.get(self.cursor) {
            if note.time > t {
                break;
            }
            self.cursor += 1;
            let held = TimeUs(note.time.0.saturating_add(AUTO_HOLD.0));
            match note.kind {
                ScratchNoteKind::Tap => self.positive_until = self.positive_until.max(held),
                ScratchNoteKind::LongStart { end, .. } => {
                    self.positive_until = self.positive_until.max(end.max(held));
                }
                // Source: SF-010
                ScratchNoteKind::LongEnd { charge: true } => {
                    self.negative_until = self.negative_until.max(held);
                }
                ScratchNoteKind::LongEnd { charge: false } => {}
            }
        }
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn pressed(&self) -> [bool; 2] {
        [
            self.positive_until.0 > self.at.0,
            self.negative_until.0 > self.at.0,
        ]
    }
}

#[cfg(test)]
mod tests;
