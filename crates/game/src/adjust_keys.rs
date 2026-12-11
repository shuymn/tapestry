use std::fmt;

use eval::{ControlId as InputControl, ScratchSettings};
use input::hid::is_axis;
use input::raw::key_identity;
use input::{AdjustmentBindings, DeviceKind, MAX_TAPPED, TapControl, TapEvent, TapObservation};

use crate::adjustment::{
    AxisQuantum, ControlId, ControlRoles, Event, HeldSet, Observation, REPEAT_US, Role as Adjust,
};
use crate::keys::KeyConfigs;
use crate::settings::{DeviceSettings, KeyConfig, Role as KeyRole, reserved_key};
use crate::tuning::SPEED_KEYS;

const _: () = assert!(MAX_TAPPED == crate::adjustment::MAX_CONTROLS && MAX_TAPPED == 128);

#[derive(Clone, Copy, Debug)]
pub struct AdjustmentKeys<'a>(&'a KeyConfig);

const fn adjustment_role(role: KeyRole) -> Option<Adjust> {
    match role {
        KeyRole::Start => Some(Adjust::Start),
        KeyRole::Select => Some(Adjust::Select),
        KeyRole::AuxNegative => Some(Adjust::AuxNegative),
        KeyRole::AuxPositive => Some(Adjust::AuxPositive),
        KeyRole::ScratchPositive => Some(Adjust::ScratchPositive),
        KeyRole::ScratchNegative => Some(Adjust::ScratchNegative),
        KeyRole::Lane(_) | KeyRole::Retry | KeyRole::Quit => None,
    }
}

impl<'a> AdjustmentKeys<'a> {
    #[must_use]
    pub const fn of(keys: &'a KeyConfig) -> Self {
        Self(keys)
    }

    pub fn roles(&self) -> impl Iterator<Item = (u32, Adjust)> + 'a {
        self.0
            .roles()
            .filter_map(|(c, r)| adjustment_role(r).map(|a| (c, a)))
    }

    pub fn check(&self, kind: DeviceKind) -> Result<(), AdjustKeyError> {
        let identity = |c: u32| match kind {
            DeviceKind::Keyboard => key_identity(InputControl(c)).0,
            DeviceKind::Controller => c,
        };
        let mut seen: Vec<(u32, AdjustBinding)> = self
            .0
            .roles()
            .filter(|(_, r)| !r.is_adjustment())
            .map(|(c, r)| (identity(c), AdjustBinding::Key(r)))
            .collect();
        for (control, role) in self.roles() {
            let key = identity(control);
            if kind == DeviceKind::Controller && is_axis(InputControl(control)) {
                return Err(AdjustKeyError::Axis(role));
            }
            let scratch = matches!(role, Adjust::ScratchPositive | Adjust::ScratchNegative);
            let own = |&(k, b): &(u32, AdjustBinding)| {
                scratch && k == key && b == AdjustBinding::Key(KeyRole::Lane(0))
            };
            if scratch && !seen.iter().any(own) {
                return Err(AdjustKeyError::NotScratch { control, role });
            }
            if !scratch
                && kind == DeviceKind::Keyboard
                && let Some(reserved_for) = reserved_key(key)
            {
                return Err(AdjustKeyError::Reserved {
                    control,
                    reserved_for,
                });
            }
            if let Some(&(_, first)) = seen.iter().find(|e| e.0 == key && !own(e)) {
                return Err(AdjustKeyError::Overlap {
                    control,
                    first,
                    second: AdjustBinding::Adjustment(role),
                });
            }
            seen.push((key, AdjustBinding::Adjustment(role)));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdjustBinding {
    Key(KeyRole),
    Adjustment(Adjust),
}

impl fmt::Display for AdjustBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key(r) => r.fmt(f),
            Self::Adjustment(r) => f.write_str(name(*r)),
        }
    }
}

const fn name(role: Adjust) -> &'static str {
    match role {
        Adjust::Start => "START",
        Adjust::Select => "SELECT",
        Adjust::AuxNegative => "the auxiliary negative key",
        Adjust::AuxPositive => "the auxiliary positive key",
        Adjust::ScratchPositive => "the scratch's positive direction",
        Adjust::ScratchNegative => "the scratch's negative direction",
        Adjust::White => "a white key",
        Adjust::Black => "a black key",
        Adjust::Slower => "slower",
        Adjust::Faster => "faster",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AdjustKeyError {
    #[error("control {control:#x} is bound to both {first} and {second}")]
    Overlap {
        control: u32,
        first: AdjustBinding,
        second: AdjustBinding,
    },
    #[error("key {control:#x} is reserved for {reserved_for}")]
    Reserved {
        control: u32,
        reserved_for: &'static str,
    },
    #[error("{} takes a button or a key, not an axis", name(*.0))]
    Axis(Adjust),
    #[error("{} takes one of the scratch's own controls, not {control:#x}", name(*role))]
    NotScratch { control: u32, role: Adjust },
    #[error("more than {MAX_TAPPED} adjustment controls")]
    TooMany,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdjustmentConfig {
    pub reversed: bool,
    pub counts_per_step: Option<u32>,
    pub scratch: ScratchSettings,
}

impl Default for AdjustmentConfig {
    fn default() -> Self {
        Self {
            reversed: false,
            counts_per_step: None,
            scratch: ScratchSettings::DEFAULT,
        }
    }
}

impl AdjustmentConfig {
    #[must_use]
    pub fn of(device: &DeviceSettings) -> Self {
        Self {
            reversed: device.scratch.adjust_reversed,
            counts_per_step: device.scratch.adjust_counts_per_step,
            scratch: device.scratch.settings(None),
        }
    }

    pub fn plan(
        &self,
        keys: &KeyConfigs,
        quantum: Option<AxisQuantum>,
        wrap: Option<u32>,
    ) -> Result<AdjustmentPlan, AdjustKeyError> {
        AdjustmentKeys::of(&keys.keyboard).check(DeviceKind::Keyboard)?;
        AdjustmentKeys::of(&keys.controller).check(DeviceKind::Controller)?;
        let mut plan = AdjustmentPlan {
            roles: ControlRoles::default(),
            bindings: AdjustmentBindings {
                controls: Vec::new(),
                latched: 0,
                wrap,
                repeating: 0,
                repeat_us: REPEAT_US,
            },
            axis: None,
            reversed: self.reversed,
            scratch: self.scratch,
            panel_roles: [0; 2],
            tuning: 0,
        };
        let [slower, faster] = SPEED_KEYS;
        let speed = [(slower, Adjust::Slower), (faster, Adjust::Faster)];
        let keyboard = AdjustmentKeys::of(&keys.keyboard)
            .roles()
            .chain(lane_roles(&keys.keyboard))
            .chain(speed);
        for (control, role) in keyboard {
            plan.add(TapControl::Key(InputControl(control)), Some(role))?;
        }
        let Some(product) = keys.controller_device else {
            return Ok(plan);
        };
        let tapped = |control| TapControl::Controller {
            product,
            control: InputControl(control),
        };
        let controller = AdjustmentKeys::of(&keys.controller).roles();
        for (control, role) in controller.chain(lane_roles(&keys.controller)) {
            plan.add(tapped(control), Some(role))?;
        }
        {
            let axis = keys
                .controller
                .lanes
                .iter()
                .find(|k| k.lane == 0 && is_axis(InputControl(k.control)));
            if let Some(axis) = axis {
                let n = plan.add(tapped(axis.control), None)?;
                plan.axis = Some((n, quantum));
            }
        }
        Ok(plan)
    }
}

fn lane_roles(keys: &KeyConfig) -> impl Iterator<Item = (u32, Adjust)> + '_ {
    keys.lanes.iter().filter_map(|k| match k.lane {
        1 | 3 | 5 | 7 => Some((k.control, Adjust::White)),
        2 | 4 | 6 => Some((k.control, Adjust::Black)),
        _ => None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdjustmentPlan {
    pub roles: ControlRoles,
    pub bindings: AdjustmentBindings,
    axis: Option<(u8, Option<AxisQuantum>)>,
    reversed: bool,
    scratch: ScratchSettings,
    panel_roles: [u128; 2],
    tuning: u128,
}

impl AdjustmentPlan {
    fn add(&mut self, control: TapControl, role: Option<Adjust>) -> Result<u8, AdjustKeyError> {
        let controls = &mut self.bindings.controls;
        let n = u8::try_from(controls.len())
            .ok()
            .filter(|&n| usize::from(n) < MAX_TAPPED)
            .ok_or(AdjustKeyError::TooMany)?;
        controls.push((control, n));
        if let Some(role) = role {
            self.roles.set(ControlId(n), role);
            if matches!(role, Adjust::Start | Adjust::Select) {
                self.bindings.latched |= 1 << n;
            }
            let [start, select] = &mut self.panel_roles;
            match role {
                Adjust::Start => *start |= 1 << n,
                Adjust::Select => *select |= 1 << n,
                _ => {}
            }
            if matches!(role, Adjust::ScratchPositive | Adjust::ScratchNegative) {
                self.bindings.repeating |= 1 << n;
            }
            if matches!(
                role,
                Adjust::Start | Adjust::Select | Adjust::Slower | Adjust::Faster
            ) {
                self.tuning |= 1 << n;
            }
        }
        Ok(n)
    }

    #[must_use]
    pub const fn panel_roles(&self) -> [u128; 2] {
        self.panel_roles
    }

    #[must_use]
    pub const fn tuning_controls(&self) -> u128 {
        self.tuning
    }

    #[must_use]
    pub fn axis(&self) -> Option<u8> {
        self.axis.map(|(n, _)| n)
    }

    #[must_use]
    pub const fn reversed(&self) -> bool {
        self.reversed
    }

    #[must_use]
    pub const fn scratch(&self) -> ScratchSettings {
        self.scratch
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn observation(&self, o: &TapObservation) -> Option<Observation> {
        let event = match o.event {
            TapEvent::Press(n) => Event::Press(ControlId(n)),
            TapEvent::Release(n) => Event::Release(ControlId(n)),
            TapEvent::Repeat(n) => Event::Repeat(ControlId(n)),
            TapEvent::Axis {
                control,
                delta,
                revolution,
            } => {
                let (n, quantum) = self.axis.filter(|&(n, _)| n == control)?;
                let quantum = AxisQuantum::wrapping(revolution).or(quantum)?;
                Event::Axis {
                    control: ControlId(n),
                    delta: if self.reversed {
                        delta.saturating_neg()
                    } else {
                        delta
                    },
                    quantum,
                }
            }
            TapEvent::Tick => Event::Tick,
            TapEvent::Lost => Event::Lost,
            TapEvent::Resync { held, verified } => Event::Resync {
                held: HeldSet(held),
                verified,
            },
            TapEvent::Opened { .. } | TapEvent::Fence(_) => {
                return None;
            }
        };
        Some(Observation {
            time: o.at,
            seq: o.seq,
            event,
        })
    }
}
