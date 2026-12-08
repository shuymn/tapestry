#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{Speed, TimeUs};

use crate::hispeed::{
    CoverKind, GREEN_TARGETS, MAX_COVER, PlayOptions, PlayOptionsError, Ratio, References,
    SpeedMode, Unrepresentable, solve, step_hispeed,
};
use crate::tuning::OFFSET_LIMIT_US;

pub const MAX_CONTROLS: usize = 128;
pub const DOUBLE_PRESS_US: i64 = 500_000;
pub const REPEAT_US: i64 = 50_000;
pub const ACCELERATE_US: i64 = 500_000;
pub const FAST_COVER_STEP: i64 = 10;
pub const AUX_COVER_STEP: i64 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ControlId(pub u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Start,
    Select,
    AuxNegative,
    AuxPositive,
    ScratchPositive,
    ScratchNegative,
    White,
    Black,
    Slower,
    Faster,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlRoles([Option<Role>; MAX_CONTROLS]);

impl Default for ControlRoles {
    fn default() -> Self {
        Self([None; MAX_CONTROLS])
    }
}

impl ControlRoles {
    pub fn set(&mut self, control: ControlId, role: Role) -> bool {
        match self.0.get_mut(usize::from(control.0)) {
            Some(slot) => {
                *slot = Some(role);
                true
            }
            None => false,
        }
    }

    #[must_use]
    pub fn get(&self, control: ControlId) -> Option<Role> {
        self.0.get(usize::from(control.0)).copied().flatten()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeldSet(pub u128);

impl HeldSet {
    #[must_use]
    pub const fn contains(self, control: ControlId) -> bool {
        (control.0 as usize) < MAX_CONTROLS && self.0 & (1 << control.0) != 0
    }

    #[must_use]
    pub const fn with(self, control: ControlId) -> Self {
        if (control.0 as usize) < MAX_CONTROLS {
            Self(self.0 | (1 << control.0))
        } else {
            self
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AxisQuantum {
    counts: u64,
    steps: u64,
}

impl AxisQuantum {
    #[must_use]
    pub fn wrapping(range: u32) -> Option<Self> {
        (range > 0).then(|| Self {
            counts: 9 * u64::from(range),
            steps: 2000,
        })
    }

    #[must_use]
    pub fn per_step(counts: u32) -> Option<Self> {
        (counts > 0).then_some(Self {
            counts: u64::from(counts),
            steps: 1,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Head {
    Frozen { opens_at: TimeUs },
    Clock { at: TimeUs, chart: TimeUs },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Press(ControlId),
    Release(ControlId),
    StaleRelease(ControlId),
    Repeat(ControlId),
    Axis {
        control: ControlId,
        delta: i64,
        quantum: AxisQuantum,
    },
    Tick,
    DisplayOffset(i64),
    Ownership,
    Phase {
        head: Head,
        generation: u32,
    },
    Prepare {
        references: References,
        speed: Speed,
    },
    Acceptance(Acceptance),
    Ingress(bool),
    Lost,
    Resync {
        held: HeldSet,
        verified: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acceptance {
    Open,
    Closed,
    Panels,
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub time: TimeUs,
    pub seq: u64,
    pub event: Event,
}

pub trait TempoMap {
    fn bpm_at(&self, head: TimeUs) -> Option<Ratio>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NoTempo;

impl TempoMap for NoTempo {
    fn bpm_at(&self, _: TimeUs) -> Option<Ratio> {
        None
    }
}

impl PresentationSnapshot {
    #[must_use]
    pub fn start_tuning(&self) -> replay::StartTuning {
        self.options.start_tuning(self.hispeed, self.target)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentationSnapshot {
    pub options: PlayOptions,
    pub hispeed: Option<Ratio>,
    pub target: Option<CoverKind>,
    pub display_offset_us: i64,
    pub adjusting: bool,
    pub generation: u32,
    pub sequence: u64,
    pub epoch: u64,
    pub scratch: crate::turntable::ScratchInput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AttachError {
    #[error("the chart's reference tempos are unavailable")]
    NoReferences,
    #[error("the hi-speed for the chart's reference tempo does not fit")]
    Unrepresentable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Augmented {
    Obs(Observation),
    Cut(i64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Diagnostics {
    pub unrepresentable: u64,
    pub out_of_order: u64,
    pub unknown_controls: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hold {
    Up,
    Held {
        role: Role,
        context: u64,
        suppressed: bool,
        pressed: TimeUs,
        next: TimeUs,
        pending: Option<(TimeUs, Request)>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AxisState {
    context: u64,
    remainder: i128,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Group {
    open: bool,
    time: TimeUs,
    coarse: i128,
    fine: i128,
    green: i128,
    cover: i128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    Coarse(i128),
    Fine(i128),
    Green(i128),
    Cover(i128),
}

impl Request {
    const fn plus(self, other: Self) -> Self {
        match (self, other) {
            (Self::Coarse(a), Self::Coarse(b)) => Self::Coarse(a.saturating_add(b)),
            (Self::Fine(a), Self::Fine(b)) => Self::Fine(a.saturating_add(b)),
            (Self::Green(a), Self::Green(b)) => Self::Green(a.saturating_add(b)),
            (Self::Cover(a), Self::Cover(b)) => Self::Cover(a.saturating_add(b)),
            (_, other) => other,
        }
    }
}

impl Group {
    const fn retract(&mut self, time: TimeUs, request: Request) {
        if !self.open || self.time.0 != time.0 {
            return;
        }
        let (field, by) = match request {
            Request::Coarse(by) => (&mut self.coarse, by),
            Request::Fine(by) => (&mut self.fine, by),
            Request::Green(by) => (&mut self.green, by),
            Request::Cover(by) => (&mut self.cover, by),
        };
        *field = field.saturating_sub(by);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mods {
    Neither,
    Start,
    Select,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tap {
    Idle,
    First(TimeUs),
    Second,
}

#[derive(Clone, Debug)]
pub struct Adjustment {
    options: PlayOptions,
    hispeed: Option<Ratio>,
    selected: CoverKind,
    roles: ControlRoles,
    holds: [Hold; MAX_CONTROLS],
    axes: [AxisState; MAX_CONTROLS],
    starts: u32,
    selects: u32,
    tap: Tap,
    context: u64,
    lost: bool,
    head: Head,
    generation: u32,
    display_offset_us: i64,
    speed: Option<Speed>,
    group: Group,
    last: Option<(TimeUs, u64)>,
    diagnostics: Diagnostics,
    published: u64,
    epoch: u64,
    opened: Option<PresentationSnapshot>,
    scratch: crate::turntable::ScratchInput,
    accepting: bool,
    panels: bool,
    ended: bool,
    closing_from: Option<TimeUs>,
    ingress: bool,
    accepted: u64,
}

impl Adjustment {
    #[must_use]
    pub fn new(
        options: PlayOptions,
        roles: ControlRoles,
        opens_at: TimeUs,
        display_offset_us: i64,
    ) -> Self {
        let mut a = Self {
            options,
            hispeed: None,
            selected: CoverKind::Lift,
            roles,
            holds: [Hold::Up; MAX_CONTROLS],
            axes: [AxisState::default(); MAX_CONTROLS],
            starts: 0,
            selects: 0,
            tap: Tap::Idle,
            context: 0,
            lost: false,
            head: Head::Frozen { opens_at },
            generation: 0,
            display_offset_us: 0,
            speed: None,
            group: Group::default(),
            last: None,
            diagnostics: Diagnostics::default(),
            published: 0,
            epoch: 0,
            opened: None,
            scratch: crate::turntable::ScratchInput::NONE,
            accepting: true,
            panels: false,
            ended: false,
            closing_from: None,
            ingress: true,
            accepted: 0,
        };
        a.hispeed = match options.hispeed().mode {
            SpeedMode::Classic => Some(Ratio::from_hundredths(
                options.hispeed().classic_hispeed_x100,
            )),
            SpeedMode::Floating => None,
        };
        a.display_offset_us = clamp_offset(display_offset_us);
        a
    }

    #[must_use]
    pub(crate) const fn between_attempts(mut self) -> Self {
        self.panels = true;
        self
    }

    pub fn enter_attempt<T: TempoMap>(&mut self, opens_at: Option<TimeUs>, tempo: &T) {
        self.close(tempo);
        let context = self.context;
        for hold in &mut self.holds {
            if let Hold::Held {
                context: c,
                suppressed,
                next,
                pending,
                ..
            } = hold
            {
                *c = context.wrapping_sub(1);
                *suppressed = true;
                *next = TimeUs(i64::MAX);
                *pending = None;
            }
        }
        self.context = context.wrapping_add(1);
        self.selected = CoverKind::Lift;
        self.axes = [AxisState::default(); MAX_CONTROLS];
        self.tap = Tap::Idle;
        if self.options.hispeed().mode == SpeedMode::Floating {
            self.hispeed = None;
        }
        self.speed = None;
        if let Some(opens_at) = opens_at {
            self.head = Head::Frozen { opens_at };
        }
    }

    pub fn attach<T: TempoMap>(
        &mut self,
        opens_at: TimeUs,
        references: Option<References>,
        speed: Speed,
        tempo: &T,
    ) -> Result<(), AttachError> {
        self.end_context(tempo);
        self.head = Head::Frozen { opens_at };
        self.prepare(references, speed, tempo)
    }

    pub fn resolve<T: TempoMap>(
        &mut self,
        opens_at: TimeUs,
        references: Option<References>,
        speed: Speed,
        tempo: &T,
    ) -> Result<(), AttachError> {
        self.close(tempo);
        self.head = Head::Frozen { opens_at };
        self.solve_for(references, speed)
    }

    fn prepare<T: TempoMap>(
        &mut self,
        references: Option<References>,
        speed: Speed,
        tempo: &T,
    ) -> Result<(), AttachError> {
        self.end_context(tempo);
        self.solve_for(references, speed)
    }

    fn solve_for(
        &mut self,
        references: Option<References>,
        speed: Speed,
    ) -> Result<(), AttachError> {
        self.speed = Some(speed);
        if self.options.hispeed().mode != SpeedMode::Floating {
            self.hispeed = Some(Ratio::from_hundredths(
                self.options.hispeed().classic_hispeed_x100,
            ));
            return Ok(());
        }
        let Some(references) = references else {
            self.hispeed = None;
            return Err(AttachError::NoReferences);
        };
        let reference = references.get(self.options.hispeed().reference);
        match playback(reference, speed).and_then(|b| self.solve_at(b)) {
            Ok(h) => {
                self.hispeed = Some(h);
                Ok(())
            }
            Err(Unrepresentable) => {
                self.diagnostics.unrepresentable += 1;
                self.hispeed = None;
                Err(AttachError::Unrepresentable)
            }
        }
    }

    #[must_use]
    pub const fn last(&self) -> Option<(TimeUs, u64)> {
        self.last
    }

    #[must_use]
    pub const fn accepting(&self) -> bool {
        self.accepting
    }

    #[must_use]
    pub const fn accepted(&self) -> u64 {
        self.accepted
    }

    pub const fn set_epoch(&mut self, epoch: u64) {
        self.epoch = epoch;
    }

    #[must_use]
    pub const fn options(&self) -> PlayOptions {
        self.options
    }

    #[must_use]
    pub const fn diagnostics(&self) -> Diagnostics {
        self.diagnostics
    }

    #[must_use]
    pub const fn modifiers_held(&self) -> bool {
        self.lost || self.starts > 0 || self.selects > 0
    }

    #[must_use]
    pub const fn opened(&self) -> Option<&PresentationSnapshot> {
        self.opened.as_ref()
    }

    #[must_use]
    pub fn snapshot(&self) -> PresentationSnapshot {
        PresentationSnapshot {
            options: self.options,
            hispeed: self.hispeed,
            target: self.target(),
            display_offset_us: self.display_offset_us,
            adjusting: !self.lost && !self.ended && (self.starts > 0 || self.selects > 0),
            generation: self.generation,
            sequence: self.published,
            epoch: self.epoch,
            scratch: if self.ended {
                crate::turntable::ScratchInput::NONE
            } else {
                self.scratch
            },
        }
    }

    pub fn set_cover_on(&mut self, kind: CoverKind, on: bool) -> Result<(), PlayOptionsError> {
        let mut covers = self.options.covers();
        covers.get_mut(kind).on = on;
        self.options.set_covers(covers)
    }

    pub fn set_options(&mut self, options: PlayOptions) {
        self.options = options;
        if options.hispeed().mode == SpeedMode::Classic {
            self.hispeed = Some(Ratio::from_hundredths(
                options.hispeed().classic_hispeed_x100,
            ));
        }
    }

    pub const fn end_at(&mut self, at: TimeUs) {
        self.ended = true;
        self.closing_from = Some(at);
    }

    pub const fn set_scratch(&mut self, scratch: crate::turntable::ScratchInput) {
        self.scratch = scratch;
    }

    pub fn drain<T: TempoMap>(
        &mut self,
        observations: impl IntoIterator<Item = Observation>,
        tempo: &T,
        writer: &mut PresentationWriter,
    ) {
        self.feed(observations.into_iter().map(Augmented::Obs), tempo, writer);
    }

    pub fn feed<T: TempoMap>(
        &mut self,
        items: impl IntoIterator<Item = Augmented>,
        tempo: &T,
        writer: &mut PresentationWriter,
    ) {
        self.take(items, tempo);
        self.publish(writer);
    }

    pub fn take<T: TempoMap>(&mut self, items: impl IntoIterator<Item = Augmented>, tempo: &T) {
        for item in items {
            match item {
                Augmented::Obs(o) => self.observe(o, tempo),
                Augmented::Cut(us) => self.cut(us, tempo),
            }
        }
    }

    pub fn publish(&mut self, writer: &mut PresentationWriter) {
        self.published = self.published.wrapping_add(1);
        writer.0.write(self.snapshot());
    }

    pub fn cut<T: TempoMap>(&mut self, us: i64, tempo: &T) {
        let (time, seq) = self.last.unwrap_or((TimeUs(i64::MIN), 0));
        self.observe(
            Observation {
                time,
                seq,
                event: Event::DisplayOffset(us),
            },
            tempo,
        );
    }

    pub fn observe<T: TempoMap>(&mut self, observation: Observation, tempo: &T) {
        let Observation {
            mut time,
            seq,
            event,
        } = observation;
        if let Some(last) = self.last
            && (time, seq) < last
        {
            self.diagnostics.out_of_order += 1;
            time = last.0;
        }
        self.last = Some((time, seq));
        if self.group.open && self.group.time != time {
            self.close(tempo);
        }
        if self.closing_from.is_some_and(|from| time >= from) {
            self.closing_from = None;
            self.close(tempo);
            self.accepting = false;
            self.panels = false;
        }
        match event {
            Event::Press(c) => self.press(c, time, tempo),
            Event::Release(c) => self.release(c, time, true, tempo),
            Event::StaleRelease(c) => self.release(c, time, false, tempo),
            Event::Repeat(c) => self.repeat(c, time),
            Event::Axis {
                control,
                delta,
                quantum,
            } => self.axis(control, delta, quantum, time),
            Event::Tick => self.tick(time),
            Event::DisplayOffset(us) => {
                self.end_context(tempo);
                self.display_offset_us = clamp_offset(us);
            }
            Event::Ownership => self.end_context(tempo),
            Event::Phase { head, generation } => {
                if generation == self.generation {
                    self.close(tempo);
                } else {
                    self.end_context(tempo);
                }
                self.head = head;
                self.generation = generation;
                if matches!(head, Head::Clock { .. }) {
                    self.opened = Some(self.snapshot());
                    self.accepting = true;
                    self.panels = false;
                    self.ended = false;
                    self.closing_from = None;
                }
            }
            Event::Acceptance(a) => {
                self.close(tempo);
                self.accepting = !matches!(a, Acceptance::Closed | Acceptance::Ended);
                self.panels = a == Acceptance::Panels;
                self.ended = a == Acceptance::Ended;
                self.closing_from = None;
            }
            Event::Ingress(open) => {
                self.close(tempo);
                self.ingress = open;
            }
            Event::Prepare { references, speed } => {
                let _ = self.prepare(Some(references), speed, tempo);
            }
            Event::Lost => {
                self.end_context(tempo);
                self.lost = true;
                self.tap = Tap::Idle;
            }
            Event::Resync { held, verified } => {
                self.end_context(tempo);
                self.resync(held);
                self.lost = !verified;
            }
        }
    }

    fn panel_held(&self) -> bool {
        self.panels && self.mods() != Mods::Neither
    }

    fn mods(&self) -> Mods {
        match (self.starts > 0, self.selects > 0) {
            (false, false) => Mods::Neither,
            (true, false) => Mods::Start,
            (false, true) => Mods::Select,
            (true, true) => Mods::Both,
        }
    }

    fn target(&self) -> Option<CoverKind> {
        let c = self.options.covers();
        if c.sudden.on {
            return Some(CoverKind::Sudden);
        }
        if c.get(self.selected).on {
            return Some(self.selected);
        }
        [CoverKind::Lift, CoverKind::Hidden]
            .into_iter()
            .find(|&k| c.get(k).on)
    }

    fn end_context<T: TempoMap>(&mut self, tempo: &T) {
        self.close(tempo);
        self.context = self.context.wrapping_add(1);
    }

    fn role(&mut self, control: ControlId) -> Option<Role> {
        let role = self.roles.get(control);
        if role.is_none() {
            self.diagnostics.unknown_controls += 1;
        }
        role
    }

    fn press<T: TempoMap>(&mut self, control: ControlId, time: TimeUs, tempo: &T) {
        let Some(role) = self.role(control) else {
            return;
        };
        let context = self.context;
        let closed = !self.accepting
            || !self.ingress
            || self.panel_held()
            || (self.panels && matches!(role, Role::Start | Role::Select));
        let Some(hold) = self.holds.get_mut(usize::from(control.0)) else {
            return;
        };
        if *hold != Hold::Up || (self.lost && !matches!(role, Role::Start | Role::Select)) {
            return;
        }
        *hold = if closed {
            Hold::Held {
                role,
                context: context.wrapping_sub(1),
                suppressed: true,
                pressed: time,
                next: TimeUs(i64::MAX),
                pending: None,
            }
        } else {
            Hold::Held {
                role,
                context,
                suppressed: false,
                pressed: time,
                next: TimeUs(time.0.saturating_add(REPEAT_US)),
                pending: None,
            }
        };
        match role {
            Role::Start | Role::Select => {
                let before = self.mods();
                if role == Role::Start {
                    self.starts += 1;
                } else {
                    self.selects += 1;
                }
                if closed {
                    if self.mods() != before {
                        self.end_context(tempo);
                    }
                } else if !self.lost {
                    self.modifiers_changed(before, time, tempo);
                }
            }
            _ if closed => {}
            Role::ScratchPositive | Role::ScratchNegative => {
                let opposite = if role == Role::ScratchPositive {
                    Role::ScratchNegative
                } else {
                    Role::ScratchPositive
                };
                let mut clash = false;
                let group = &mut self.group;
                for h in &mut self.holds {
                    if let Hold::Held {
                        role: r,
                        context: c,
                        suppressed,
                        pending,
                        ..
                    } = h
                        && *r == opposite
                    {
                        if let Some((at, request)) = pending.take()
                            && at == time
                            && *c == context
                        {
                            group.retract(time, request);
                        }
                        *suppressed = true;
                        clash = true;
                    }
                }
                if clash {
                    if let Some(Hold::Held { suppressed, .. }) =
                        self.holds.get_mut(usize::from(control.0))
                    {
                        *suppressed = true;
                    }
                } else {
                    let request = self.act(role, 1, time);
                    self.note(control, time, request);
                }
            }
            _ => {
                self.act(role, AUX_COVER_STEP, time);
            }
        }
    }

    fn release<T: TempoMap>(
        &mut self,
        control: ControlId,
        time: TimeUs,
        admitted: bool,
        tempo: &T,
    ) {
        let Some(hold) = self.holds.get_mut(usize::from(control.0)) else {
            self.diagnostics.unknown_controls += 1;
            return;
        };
        let Hold::Held { role, .. } = *hold else {
            return;
        };
        *hold = Hold::Up;
        let before = self.mods();
        match role {
            Role::Start => self.starts = self.starts.saturating_sub(1),
            Role::Select => self.selects = self.selects.saturating_sub(1),
            _ => return,
        }
        if self.mods() != before {
            self.end_context(tempo);
            if self.mods() == Mods::Neither && self.tap == Tap::Second {
                self.tap = Tap::Idle;
                if admitted && !self.lost && self.accepting && !self.panels {
                    self.toggle_sudden(time, tempo);
                }
            }
        }
    }

    fn modifiers_changed<T: TempoMap>(&mut self, before: Mods, time: TimeUs, tempo: &T) {
        let after = self.mods();
        if after == before {
            return;
        }
        self.end_context(tempo);
        match (before, after) {
            (Mods::Neither, Mods::Start) => match self.tap {
                Tap::First(first) if time.0.saturating_sub(first.0) < DOUBLE_PRESS_US => {
                    self.tap = Tap::Second;
                }
                _ => self.tap = Tap::First(time),
            },
            (_, Mods::Both) => {
                self.tap = Tap::Idle;
                let c = self.options.covers();
                if c.lift.on && c.hidden.on {
                    self.selected = match self.selected {
                        CoverKind::Lift => CoverKind::Hidden,
                        _ => CoverKind::Lift,
                    };
                    self.accepted = self.accepted.wrapping_add(1);
                }
            }
            _ => {}
        }
    }

    fn toggle_sudden<T: TempoMap>(&mut self, time: TimeUs, tempo: &T) {
        let mut options = self.options;
        let shown = {
            let (_, covers) = options.parts_mut();
            covers.sudden.on = !covers.sudden.on;
            covers.sudden.on
        };
        let mut hispeed = self.hispeed;
        if shown && options.hispeed().mode == SpeedMode::Floating {
            let solved = self.bpm_at(time, tempo).and_then(|b| {
                b.map(|b| solve(b, options.hispeed().green_target, &options.covers()))
                    .transpose()
            });
            match solved {
                Ok(Some(h)) => hispeed = Some(h),
                Ok(None) => {}
                Err(Unrepresentable) => {
                    self.diagnostics.unrepresentable += 1;
                    return;
                }
            }
        }
        self.options = options;
        self.hispeed = hispeed;
        self.accepted = self.accepted.wrapping_add(1);
        self.context = self.context.wrapping_add(1);
    }

    fn repeat(&mut self, control: ControlId, time: TimeUs) {
        if self.lost || !self.accepting || !self.ingress || self.panel_held() {
            return;
        }
        if let Some(&Hold::Held {
            role: role @ (Role::Slower | Role::Faster),
            context,
            ..
        }) = self.holds.get(usize::from(control.0))
            && context == self.context
        {
            self.act(role, 1, time);
        }
    }

    fn tick(&mut self, time: TimeUs) {
        if self.lost || !self.accepting || !self.ingress || self.panel_held() {
            return;
        }
        let context = self.context;
        for i in 0..self.holds.len() {
            let Ok(control) = u8::try_from(i).map(ControlId) else {
                break;
            };
            let Some(Hold::Held {
                role: role @ (Role::ScratchPositive | Role::ScratchNegative),
                context: c,
                suppressed: false,
                pressed,
                next,
                ..
            }) = self.holds.get_mut(i)
            else {
                continue;
            };
            if *c != context || time < *next {
                continue;
            }
            let role = *role;
            let missed = (time.0 - next.0) / REPEAT_US + 1;
            next.0 = next.0.saturating_add(missed.saturating_mul(REPEAT_US));
            let q = if time.0.saturating_sub(pressed.0) >= ACCELERATE_US {
                FAST_COVER_STEP
            } else {
                1
            };
            let request = self.act(role, q, time);
            self.note(control, time, request);
        }
    }

    fn note(&mut self, control: ControlId, time: TimeUs, request: Option<Request>) {
        let Some(request) = request else {
            return;
        };
        if let Some(Hold::Held { pending, .. }) = self.holds.get_mut(usize::from(control.0)) {
            *pending = Some(match *pending {
                Some((at, earlier)) if at == time => (time, earlier.plus(request)),
                _ => (time, request),
            });
        }
    }

    fn axis(&mut self, control: ControlId, delta: i64, quantum: AxisQuantum, time: TimeUs) {
        if self.lost || !self.accepting || !self.ingress || self.panel_held() {
            return;
        }
        let context = self.context;
        let Some(state) = self.axes.get_mut(usize::from(control.0)) else {
            self.diagnostics.unknown_controls += 1;
            return;
        };
        if state.context != context {
            *state = AxisState {
                context,
                remainder: 0,
            };
            return;
        }
        let counts = i128::from(quantum.counts);
        state.remainder = state
            .remainder
            .saturating_add(i128::from(delta) * i128::from(quantum.steps));
        let n = state.remainder / counts;
        state.remainder -= n * counts;
        if n != 0 {
            self.act_steps(Role::ScratchPositive, n, 1, time);
        }
    }

    fn act(&mut self, role: Role, cover_step: i64, time: TimeUs) -> Option<Request> {
        self.act_steps(role, 1, cover_step, time)
    }

    fn act_steps(&mut self, role: Role, n: i128, cover_step: i64, time: TimeUs) -> Option<Request> {
        let mods = self.mods();
        let floating = self.options.hispeed().mode == SpeedMode::Floating;
        let target = self.target().is_some();
        let sign = match role {
            Role::Black
            | Role::Faster
            | Role::AuxPositive
            | Role::ScratchPositive
            | Role::Start
            | Role::Select => 1,
            Role::White | Role::Slower | Role::AuxNegative | Role::ScratchNegative => -1,
        };
        let request = match (mods, role) {
            (Mods::Both, _) | (_, Role::Start | Role::Select) => return None,
            (_, Role::Slower | Role::Faster) | (Mods::Start, Role::White | Role::Black) => {
                Request::Coarse(n.saturating_mul(sign))
            }
            (Mods::Select, _) if floating => Request::Green(n.saturating_mul(sign)),
            (
                Mods::Start,
                Role::AuxNegative
                | Role::AuxPositive
                | Role::ScratchPositive
                | Role::ScratchNegative,
            ) => {
                if target {
                    Request::Cover(
                        n.saturating_mul(i128::from(cover_step))
                            .saturating_mul(sign),
                    )
                } else {
                    Request::Fine(n.saturating_mul(sign))
                }
            }
            _ => return None,
        };
        if mods == Mods::Start {
            self.tap = Tap::Idle;
        }
        let g = &mut self.group;
        if !g.open {
            *g = Group {
                open: true,
                time,
                ..Group::default()
            };
        }
        let (field, by) = match request {
            Request::Coarse(by) => (&mut g.coarse, by),
            Request::Fine(by) => (&mut g.fine, by),
            Request::Green(by) => (&mut g.green, by),
            Request::Cover(by) => (&mut g.cover, by),
        };
        *field = field.saturating_add(by);
        Some(request)
    }

    fn close<T: TempoMap>(&mut self, tempo: &T) {
        let group = std::mem::take(&mut self.group);
        if !group.open {
            return;
        }
        let mut options = self.options;
        let mut hispeed = self.hispeed;
        let target = self.target();
        let result = (|| -> Result<(), Unrepresentable> {
            let (h, covers) = options.parts_mut();
            let floating = h.mode == SpeedMode::Floating;
            let mut solve_needed = false;
            if (group.coarse != 0 || group.fine != 0)
                && let Some(current) = hispeed
            {
                let step = i64::from(if floating {
                    h.floating_step_x100
                } else {
                    h.classic_step_x100
                });
                let by = group
                    .coarse
                    .saturating_mul(i128::from(step))
                    .saturating_add(group.fine);
                let by = i64::try_from(by).unwrap_or(if by < 0 { i64::MIN } else { i64::MAX });
                let next = step_hispeed(current, by)?;
                if !floating {
                    h.classic_hispeed_x100 = next.hundredths().ok_or(Unrepresentable)?;
                }
                hispeed = Some(next);
            }
            if group.green != 0 {
                let g = i128::from(h.green_target).saturating_add(group.green);
                let g = g.clamp(i128::from(GREEN_TARGETS.0), i128::from(GREEN_TARGETS.1));
                h.green_target = u32::try_from(g).map_err(|_| Unrepresentable)?;
                solve_needed = true;
            }
            if group.cover != 0
                && let Some(kind) = target
            {
                let cover = covers.get_mut(kind);
                let by = if kind == CoverKind::Sudden {
                    group.cover
                } else {
                    group.cover.saturating_neg()
                };
                let amount = i128::from(cover.amount)
                    .saturating_add(by)
                    .clamp(0, i128::from(MAX_COVER));
                cover.amount = u16::try_from(amount).map_err(|_| Unrepresentable)?;
                solve_needed |= floating && kind != CoverKind::Hidden;
            }
            if solve_needed && let Some(b) = self.bpm_at(group.time, tempo)? {
                hispeed = Some(solve(b, h.green_target, covers)?);
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.options = options;
                self.hispeed = hispeed;
                if group.coarse != 0 || group.fine != 0 || group.green != 0 || group.cover != 0 {
                    self.accepted = self.accepted.wrapping_add(1);
                }
            }
            Err(Unrepresentable) => self.diagnostics.unrepresentable += 1,
        }
    }

    fn bpm_at<T: TempoMap>(
        &self,
        time: TimeUs,
        tempo: &T,
    ) -> Result<Option<Ratio>, Unrepresentable> {
        let Some(speed) = self.speed else {
            return Ok(None);
        };
        let base = match self.head {
            Head::Frozen { opens_at } => opens_at.0,
            Head::Clock { at, chart } => chart.0.saturating_add(time.0.saturating_sub(at.0)),
        };
        let head = TimeUs(base.saturating_add(self.display_offset_us));
        let Some(bpm) = tempo.bpm_at(head) else {
            return Ok(None);
        };
        playback(bpm, speed).map(Some)
    }

    fn solve_at(&self, bpm: Ratio) -> Result<Ratio, Unrepresentable> {
        let covers = self.options.covers();
        solve(bpm, self.options.hispeed().green_target, &covers)
    }

    fn resync(&mut self, held: HeldSet) {
        let context = self.context;
        self.starts = 0;
        self.selects = 0;
        for (i, hold) in self.holds.iter_mut().enumerate() {
            let control = ControlId(u8::try_from(i).unwrap_or(u8::MAX));
            if !held.contains(control) {
                *hold = Hold::Up;
                continue;
            }
            let Some(role) = self.roles.get(control) else {
                *hold = Hold::Up;
                continue;
            };
            match role {
                Role::Start => self.starts += 1,
                Role::Select => self.selects += 1,
                _ => {}
            }
            *hold = Hold::Held {
                role,
                context: context.wrapping_sub(1),
                suppressed: true,
                pressed: TimeUs(0),
                next: TimeUs(i64::MAX),
                pending: None,
            };
        }
        self.lost = false;
        self.tap = Tap::Idle;
    }
}

fn clamp_offset(us: i64) -> i64 {
    us.clamp(-OFFSET_LIMIT_US, OFFSET_LIMIT_US)
}

pub(crate) fn playback(bpm: Ratio, speed: Speed) -> Result<Ratio, Unrepresentable> {
    let (k, d) = speed.ratio();
    let speed = Ratio::new(u64::from(k), u64::from(d)).ok_or(Unrepresentable)?;
    bpm.times(speed)
}

#[derive(Debug)]
pub struct PresentationWriter(triple_buffer::Input<PresentationSnapshot>);

impl PresentationWriter {
    pub fn write(&mut self, snapshot: PresentationSnapshot) {
        self.0.write(snapshot);
    }
}

#[derive(Debug)]
pub struct PresentationReader(triple_buffer::Output<PresentationSnapshot>);

impl PresentationReader {
    pub fn read(&mut self) -> &PresentationSnapshot {
        self.0.read()
    }
}

#[must_use]
pub fn presentation_link(
    initial: &PresentationSnapshot,
) -> (PresentationWriter, PresentationReader) {
    let (input, output) = triple_buffer::triple_buffer(initial);
    (PresentationWriter(input), PresentationReader(output))
}
