use std::time::{Duration, Instant};

use eval::ControlId;
use input::hid::{HidProduct, is_axis, widened_wrap};
use input::{Capture, DeviceKind, Watched};

use crate::adjust_keys::AdjustKeyError;
use crate::adjustment::Role as Adjust;
use crate::settings::{DeviceSettings, KeyConfig, KeyError, LaneKey, Role};

pub const CANCEL_KEY: u32 = 0x01;
pub const KEEP_KEY: u32 = 0x58;

pub const ROLES: [Role; 14] = [
    Role::Lane(0),
    Role::Lane(1),
    Role::Lane(2),
    Role::Lane(3),
    Role::Lane(4),
    Role::Lane(5),
    Role::Lane(6),
    Role::Lane(7),
    Role::Retry,
    Role::Quit,
    Role::Start,
    Role::Select,
    Role::AuxNegative,
    Role::AuxPositive,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bound {
    pub kind: DeviceKind,
    pub control: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyConfigs {
    pub keyboard: KeyConfig,
    pub controller: KeyConfig,
    pub controller_device: Option<HidProduct>,
}

impl From<&DeviceSettings> for KeyConfigs {
    fn from(d: &DeviceSettings) -> Self {
        Self {
            keyboard: d.keyboard.clone(),
            controller: d.controller.clone(),
            controller_device: d.controller_device.map(Into::into),
        }
    }
}

impl KeyConfigs {
    #[must_use]
    pub const fn of(&self, kind: DeviceKind) -> &KeyConfig {
        match kind {
            DeviceKind::Keyboard => &self.keyboard,
            DeviceKind::Controller => &self.controller,
        }
    }

    pub fn check(&self) -> Result<(), KeyError> {
        self.keyboard.check(DeviceKind::Keyboard)?;
        self.controller.check(DeviceKind::Controller)
    }

    fn scratch_digital(&self, kind: DeviceKind) -> Vec<u32> {
        self.of(kind)
            .lanes
            .iter()
            .filter(|k| k.lane == 0)
            .filter(|k| kind == DeviceKind::Keyboard || !is_axis(ControlId(k.control)))
            .map(|k| k.control)
            .collect()
    }

    fn scratch_axis(&self) -> Option<u32> {
        self.controller
            .lanes
            .iter()
            .find(|k| k.lane == 0 && is_axis(ControlId(k.control)))
            .map(|k| k.control)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Key(KeyError),
    NothingToKeep(Role),
    OtherController,
    UnknownController,
    NotATurn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Press {
    Bound(Role, Vec<Bound>),
    Refused(Refusal),
    Done(KeyConfigs),
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LearntRange {
    pub declared: (i32, i32),
    pub observed: (i32, i32),
    pub wrap: u32,
    pub widened: bool,
}

#[derive(Clone, Debug)]
pub struct KeyConfigFlow {
    current: KeyConfigs,
    steps: Vec<Role>,
    bound: Vec<(Role, Vec<Bound>)>,
    directions: Vec<(Role, Bound)>,
    choosing: Option<Vec<DeviceKind>>,
    refused: Option<Refusal>,
    device: Option<HidProduct>,
    learning: Option<Option<Watched>>,
    learnt: Option<LearntRange>,
    turning: bool,
    menu_reversed: Option<bool>,
    reversing: bool,
    adjust_reversed: Option<bool>,
}

impl KeyConfigFlow {
    #[must_use]
    pub fn new(current: KeyConfigs) -> Self {
        Self {
            current,
            steps: ROLES.to_vec(),
            bound: Vec::new(),
            directions: Vec::new(),
            choosing: None,
            refused: None,
            device: None,
            learning: None,
            learnt: None,
            turning: false,
            menu_reversed: None,
            reversing: false,
            adjust_reversed: None,
        }
    }

    #[must_use]
    pub fn steps(&self) -> &[Role] {
        &self.steps
    }

    #[must_use]
    pub fn other_direction(&self) -> bool {
        self.bound.len() == 1 && self.role() == Some(Role::Lane(0))
    }

    #[must_use]
    pub fn choosing(&self) -> Option<DeviceKind> {
        if self.role() != Some(Role::ScratchPositive) {
            return None;
        }
        let asked = self
            .bound
            .iter()
            .filter(|(r, _)| *r == Role::ScratchPositive)
            .count();
        self.choosing.as_ref()?.get(asked).copied()
    }

    #[must_use]
    pub const fn learning(&self) -> Option<Option<Watched>> {
        self.learning
    }

    #[must_use]
    pub const fn learnt(&self) -> Option<LearntRange> {
        self.learnt
    }

    #[must_use]
    pub fn widened(&self) -> Option<u32> {
        self.learnt.filter(|l| l.widened).map(|l| l.wrap)
    }

    #[must_use]
    pub const fn turning(&self) -> bool {
        self.turning
    }

    #[must_use]
    pub const fn menu_reversed(&self) -> Option<bool> {
        self.menu_reversed
    }

    #[must_use]
    pub const fn reversing(&self) -> bool {
        self.reversing
    }

    #[must_use]
    pub const fn adjust_reversed(&self) -> Option<bool> {
        self.adjust_reversed
    }

    #[must_use]
    pub fn role(&self) -> Option<Role> {
        self.steps.get(self.bound.len()).copied()
    }

    #[must_use]
    pub fn bound(&self) -> &[(Role, Vec<Bound>)] {
        &self.bound
    }

    #[must_use]
    pub const fn refused(&self) -> Option<Refusal> {
        self.refused
    }

    #[must_use]
    pub fn current(&self, role: Role) -> Vec<Bound> {
        let mut found = Vec::new();
        for kind in [DeviceKind::Keyboard, DeviceKind::Controller] {
            if kind != DeviceKind::Keyboard && matches!(role, Role::Retry | Role::Quit) {
                continue;
            }
            let bound = self.current.of(kind).roles().filter(|&(_, r)| r == role);
            found.extend(bound.map(|(control, _)| Bound { kind, control }));
        }
        found
    }

    fn configs(
        bound: &[(Role, Vec<Bound>)],
        directions: &[(Role, Bound)],
        device: Option<HidProduct>,
    ) -> KeyConfigs {
        let mut c = KeyConfigs {
            keyboard: KeyConfig::default(),
            controller: KeyConfig::default(),
            controller_device: None,
        };
        let each = bound
            .iter()
            .flat_map(|(role, controls)| controls.iter().map(|b| (*role, *b)))
            .chain(directions.iter().copied());
        for (role, b) in each {
            let keys = match b.kind {
                DeviceKind::Keyboard => &mut c.keyboard,
                DeviceKind::Controller => &mut c.controller,
            };
            let control = Some(b.control);
            match role {
                Role::Lane(lane) => keys.lanes.push(LaneKey {
                    control: b.control,
                    lane,
                }),
                Role::Retry => keys.retry = control,
                Role::Quit => keys.quit = control,
                Role::Start => keys.start = control,
                Role::Select => keys.select = control,
                Role::AuxNegative => keys.aux_negative = control,
                Role::AuxPositive => keys.aux_positive = control,
                Role::ScratchPositive => keys.scratch_positive = control,
                Role::ScratchNegative => keys.scratch_negative = control,
            }
        }
        if c.controller.roles().next().is_some() {
            c.controller_device = device;
        }
        c
    }

    fn result(&self) -> KeyConfigs {
        Self::configs(&self.bound, &self.directions, self.device)
    }

    fn refuse(&mut self, r: Refusal) -> Press {
        self.refused = Some(r);
        Press::Refused(r)
    }

    pub fn press(&mut self, pressed: Bound) -> Press {
        self.press_from(pressed, None)
    }

    pub fn press_from(&mut self, pressed: Bound, product: Option<HidProduct>) -> Press {
        let keyboard = pressed.kind == DeviceKind::Keyboard;
        if self.reversing {
            return match (keyboard, pressed.control) {
                (true, CANCEL_KEY) => Press::Cancelled,
                (true, KEEP_KEY) => self.reverse(None),
                _ => self.refuse(Refusal::NotATurn),
            };
        }
        let Some(role) = self.role() else {
            return Press::Done(self.result());
        };
        if keyboard && pressed.control == CANCEL_KEY {
            return Press::Cancelled;
        }
        let keep = keyboard && pressed.control == KEEP_KEY;
        if role == Role::ScratchPositive {
            return self.choose_positive(pressed, keep, product);
        }
        if role == Role::ScratchNegative {
            return self.choose_negative(pressed, keep, product);
        }
        let (chosen, from) = if keep && self.other_direction() {
            (Vec::new(), None)
        } else if keep {
            let kept = self.current(role);
            if kept.is_empty() && matches!(role, Role::Lane(_)) {
                return self.refuse(Refusal::NothingToKeep(role));
            }
            (kept, self.current.controller_device)
        } else {
            (vec![pressed], product)
        };
        let controller = chosen.iter().any(|b| b.kind == DeviceKind::Controller);
        let device = if controller {
            let Some(from) = from else {
                return self.refuse(Refusal::UnknownController);
            };
            if self.device.is_some_and(|d| d != from) {
                return self.refuse(Refusal::OtherController);
            }
            Some(from)
        } else {
            self.device
        };
        self.bound.push((role, chosen.clone()));
        let candidate = Self::configs(&self.bound, &self.directions, device);
        if let Err(e) = candidate.check() {
            self.bound.pop();
            return self.refuse(Refusal::Key(e));
        }
        self.device = device;
        self.refused = None;
        let one_direction = !keep
            && !(pressed.kind == DeviceKind::Controller && is_axis(ControlId(pressed.control)));
        if role == Role::Lane(0) && self.bound.len() == 1 && one_direction {
            self.steps.insert(1, Role::Lane(0));
        }
        self.next(role, chosen)
    }

    fn controller_of(&self, pressed: Bound, product: Option<HidProduct>) -> Result<(), Refusal> {
        if pressed.kind != DeviceKind::Controller {
            return Ok(());
        }
        let Some(from) = product else {
            return Err(Refusal::UnknownController);
        };
        if self.device.is_some_and(|d| d != from) {
            return Err(Refusal::OtherController);
        }
        Ok(())
    }

    fn choose_positive(
        &mut self,
        pressed: Bound,
        keep: bool,
        product: Option<HidProduct>,
    ) -> Press {
        let Some(kind) = self.choosing() else {
            return Press::Done(self.result());
        };
        let controls = self.result().scratch_digital(kind);
        let chosen = if keep {
            match self.current.of(kind).scratch_positive {
                Some(c) if controls.contains(&c) => c,
                _ => return self.refuse(Refusal::NothingToKeep(Role::ScratchPositive)),
            }
        } else if pressed.kind == kind && controls.contains(&pressed.control) {
            if let Err(r) = self.controller_of(pressed, product) {
                return self.refuse(r);
            }
            pressed.control
        } else {
            return self.refuse(Refusal::Key(KeyError::Adjustment(
                AdjustKeyError::NotScratch {
                    control: pressed.control,
                    role: Adjust::ScratchPositive,
                },
            )));
        };
        let positive = Bound {
            kind,
            control: chosen,
        };
        let kept_negative = self
            .current
            .of(kind)
            .scratch_negative
            .filter(|&c| keep && c != chosen && controls.contains(&c));
        match (kept_negative, &controls[..]) {
            (Some(control), _) => self
                .directions
                .push((Role::ScratchNegative, Bound { kind, control })),
            (None, [a, b]) => {
                let control = if *a == chosen { *b } else { *a };
                self.directions
                    .push((Role::ScratchNegative, Bound { kind, control }));
            }
            (None, _) if !keep && controls.len() > 2 => {
                let at = self.bound.len() + 1;
                self.steps.insert(at, Role::ScratchNegative);
            }
            (None, _) => {}
        }
        self.bound.push((Role::ScratchPositive, vec![positive]));
        self.refused = None;
        self.next(Role::ScratchPositive, vec![positive])
    }

    fn choose_negative(
        &mut self,
        pressed: Bound,
        keep: bool,
        product: Option<HidProduct>,
    ) -> Press {
        let Some((_, positive)) = self
            .bound
            .iter()
            .rev()
            .find(|(r, _)| *r == Role::ScratchPositive)
        else {
            return Press::Done(self.result());
        };
        let Some(&positive) = positive.first() else {
            return Press::Done(self.result());
        };
        let kind = positive.kind;
        let controls = self.result().scratch_digital(kind);
        let usable = |c: u32| c != positive.control && controls.contains(&c);
        let chosen = if keep {
            match self.current.of(kind).scratch_negative {
                Some(c) if usable(c) => c,
                _ => return self.refuse(Refusal::NothingToKeep(Role::ScratchNegative)),
            }
        } else if pressed.kind == kind && usable(pressed.control) {
            if let Err(r) = self.controller_of(pressed, product) {
                return self.refuse(r);
            }
            pressed.control
        } else {
            return self.refuse(Refusal::Key(KeyError::Adjustment(
                AdjustKeyError::NotScratch {
                    control: pressed.control,
                    role: Adjust::ScratchNegative,
                },
            )));
        };
        let negative = Bound {
            kind,
            control: chosen,
        };
        self.bound.push((Role::ScratchNegative, vec![negative]));
        self.refused = None;
        self.next(Role::ScratchNegative, vec![negative])
    }

    fn next(&mut self, role: Role, chosen: Vec<Bound>) -> Press {
        if self.role().is_none() && self.choosing.is_none() {
            let configs = self.result();
            let mut choosing = Vec::new();
            for kind in [DeviceKind::Keyboard, DeviceKind::Controller] {
                match configs.scratch_digital(kind)[..] {
                    [] => {}
                    [control] => self
                        .directions
                        .push((Role::ScratchPositive, Bound { kind, control })),
                    _ => {
                        choosing.push(kind);
                        self.steps.push(Role::ScratchPositive);
                    }
                }
            }
            self.choosing = Some(choosing);
        }
        if self.role().is_some() {
            return Press::Bound(role, chosen);
        }
        if self.result().scratch_axis().is_some() {
            self.reversing = true;
            return Press::Bound(role, chosen);
        }
        Press::Done(self.result())
    }

    pub fn reverse(&mut self, reversed: Option<bool>) -> Press {
        self.reversing = false;
        self.refused = None;
        self.adjust_reversed = reversed;
        Press::Done(self.result())
    }
}

pub trait KeyScreen {
    fn show(&mut self, flow: &KeyConfigFlow);
    fn wait(&mut self);
    fn closed(&self) -> bool;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyConfigEnd {
    Done(KeyConfigs, Option<u32>, Option<bool>, Option<bool>),
    Cancelled,
    Closed,
}

pub const LEARN_TIME: Duration = Duration::from_secs(10);

pub const SETTLE_TIME: Duration = Duration::from_millis(500);

pub fn capture_keys(
    capture: &Capture,
    screen: &mut impl KeyScreen,
    current: KeyConfigs,
    wrap: Option<u32>,
) -> KeyConfigEnd {
    capture_keys_within(capture, screen, current, wrap, LEARN_TIME, SETTLE_TIME)
}

pub fn capture_keys_within(
    capture: &Capture,
    screen: &mut impl KeyScreen,
    current: KeyConfigs,
    wrap: Option<u32>,
    limit: Duration,
    settle: Duration,
) -> KeyConfigEnd {
    let mut flow = KeyConfigFlow::new(current);
    capture.arm();
    loop {
        screen.show(&flow);
        screen.wait();
        if screen.closed() {
            return KeyConfigEnd::Closed;
        }
        let Some((control, kind)) = capture.take() else {
            continue;
        };
        let pressed = Bound {
            kind,
            control: control.0,
        };
        let product = match kind {
            DeviceKind::Keyboard => None,
            DeviceKind::Controller => capture.product(),
        };
        let done = |flow: &KeyConfigFlow, keys| {
            KeyConfigEnd::Done(
                keys,
                flow.widened(),
                flow.menu_reversed,
                flow.adjust_reversed,
            )
        };
        match flow.press_from(pressed, product) {
            Press::Done(keys) => return done(&flow, keys),
            Press::Cancelled => return KeyConfigEnd::Cancelled,
            Press::Bound(Role::Lane(0), ref chosen)
                if flow.bound.len() == 1
                    && chosen.len() == 1
                    && chosen[0].kind == DeviceKind::Controller
                    && is_axis(ControlId(chosen[0].control)) =>
            {
                let axis = ControlId(chosen[0].control);
                if let Some(end) = learn_range(capture, screen, &mut flow, axis, limit) {
                    return end;
                }
                let wrap = flow.widened().or(wrap);
                let turn = Turn::Menu;
                if let Some(end) =
                    learn_direction(capture, screen, &mut flow, axis, wrap, settle, turn)
                {
                    return end;
                }
                capture.arm();
            }
            Press::Bound(..) if flow.reversing() => {
                if let Some(axis) = flow.result().scratch_axis() {
                    let wrap = flow.widened().or(wrap);
                    let (axis, turn) = (ControlId(axis), Turn::Adjust);
                    if let Some(end) =
                        learn_direction(capture, screen, &mut flow, axis, wrap, settle, turn)
                    {
                        return end;
                    }
                }
                flow.reversing = false;
                return done(&flow, flow.result());
            }
            Press::Bound(..) | Press::Refused(_) => capture.arm(),
        }
    }
}

fn learn_range(
    capture: &Capture,
    screen: &mut impl KeyScreen,
    flow: &mut KeyConfigFlow,
    control: ControlId,
    limit: Duration,
) -> Option<KeyConfigEnd> {
    capture.watch(control);
    capture.arm();
    let started = Instant::now();
    let seen = loop {
        flow.learning = Some(capture.watch_result());
        screen.show(flow);
        screen.wait();
        if screen.closed() {
            capture.unwatch();
            return Some(KeyConfigEnd::Closed);
        }
        if let Some((key, DeviceKind::Keyboard)) = capture.take() {
            match key.0 {
                CANCEL_KEY => {
                    capture.unwatch();
                    return Some(KeyConfigEnd::Cancelled);
                }
                KEEP_KEY => break capture.watch_result(),
                _ => {}
            }
        }
        capture.arm();
        let seen = capture.watch_result();
        if seen.is_some_and(|w| w.forward && w.backward) || started.elapsed() >= limit {
            break seen;
        }
    };
    capture.unwatch();
    flow.learning = None;
    flow.learnt = seen.map(|w| {
        let widened = widened_wrap(&w.cap, w.lo, w.hi);
        LearntRange {
            declared: (w.cap.min, w.cap.max),
            observed: (w.lo, w.hi),
            wrap: widened.unwrap_or(w.cap.wrap),
            widened: widened.is_some(),
        }
    });
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    Menu,
    Adjust,
}

fn learn_direction(
    capture: &Capture,
    screen: &mut impl KeyScreen,
    flow: &mut KeyConfigFlow,
    control: ControlId,
    wrap: Option<u32>,
    settle: Duration,
    turn: Turn,
) -> Option<KeyConfigEnd> {
    flow.turning = turn == Turn::Menu;
    let mut answer = None;
    if let Some(wrap) = wrap {
        capture.set_revolution(control, wrap);
    }
    capture.arm();
    let started = Instant::now();
    let mut settled = settle.is_zero();
    let end = loop {
        screen.show(flow);
        screen.wait();
        if screen.closed() {
            break Some(KeyConfigEnd::Closed);
        }
        let settling = !settled && started.elapsed() >= settle;
        settled |= settling;
        match capture.take() {
            Some((ControlId(CANCEL_KEY), DeviceKind::Keyboard)) => {
                break Some(KeyConfigEnd::Cancelled);
            }
            Some((ControlId(KEEP_KEY), DeviceKind::Keyboard)) => break None,
            Some((c, DeviceKind::Controller))
                if settled && !settling && c == control && capture.product() == flow.device =>
            {
                answer = Some(capture.lower());
                break None;
            }
            Some(_) => capture.arm(),
            None if settling => capture.arm(),
            None => {}
        }
    };
    capture.clear_revolution();
    flow.turning = false;
    if end.is_none() {
        match turn {
            Turn::Menu => flow.menu_reversed = answer,
            Turn::Adjust => {
                flow.reverse(answer);
            }
        }
    }
    end
}
