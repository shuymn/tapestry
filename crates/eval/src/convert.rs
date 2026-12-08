#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{LANE_COUNT, Lane, TimeUs};

use crate::EvalError;
use crate::input::{
    AxisMode, ControlId, DeviceProfile, InputKind, InputStart, MAX_AXES, MAX_AXES_PER_SOURCE,
    MAX_BINDINGS, MAX_BINDINGS_PER_SOURCE, PhysicalInputEvent, ScratchSettings, SourceId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneEdge {
    Press(Lane, PressInput),
    Release(Lane),
    Turn(Lane, PressInput),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PressInput {
    pub source: SourceId,
    pub control: ControlId,
    pub direction: Option<AxisDirection>,
    pub directional: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Edges {
    items: [LaneEdge; LANE_COUNT],
    len: usize,
}

impl Edges {
    const fn new() -> Self {
        Self {
            items: [LaneEdge::Release(Lane::SCRATCH); LANE_COUNT],
            len: 0,
        }
    }

    fn push(&mut self, edge: LaneEdge) {
        if let Some(slot) = self.items.get_mut(self.len) {
            *slot = edge;
            self.len += 1;
        }
    }

    #[must_use]
    #[expect(
        clippy::indexing_slicing,
        reason = "`push` keeps `len` at most the capacity"
    )]
    pub fn as_slice(&self) -> &[LaneEdge] {
        &self.items[..self.len]
    }
}

#[derive(Clone, Debug)]
struct SourceState {
    bindings: Vec<(ControlId, Lane)>,
    pressed: Vec<bool>,
    axes: Vec<(ControlId, usize)>,
    controls: [u16; LANE_COUNT],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisDirection {
    Forward,
    Backward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnStep {
    None,
    Press,
    Reverse,
    Hold,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AxisTurn {
    settings: ScratchSettings,
    moved: i64,
    last_move: Option<TimeUs>,
    press: Option<(AxisDirection, TimeUs)>,
}

impl AxisTurn {
    #[must_use]
    pub const fn new(settings: ScratchSettings) -> Self {
        Self {
            settings,
            moved: 0,
            last_move: None,
            press: None,
        }
    }

    #[must_use]
    pub const fn pressed(&self) -> Option<(AxisDirection, TimeUs)> {
        self.press
    }

    pub const fn release(&mut self) -> bool {
        let was = self.press.take().is_some();
        self.moved = 0;
        was
    }

    pub const fn clear(&mut self) {
        self.moved = 0;
        self.last_move = None;
        self.press = None;
    }

    pub fn step(&mut self, d: i64, at: TimeUs) -> TurnStep {
        if d == 0 {
            return TurnStep::None;
        }
        let s = self.settings;
        let release_after = i64::from(s.release_after_us);
        let paused = self
            .last_move
            .is_none_or(|m| at.0.saturating_sub(m.0) > release_after);
        if paused || self.moved.signum() != d.signum() {
            self.moved = 0;
        }
        self.moved = self.moved.saturating_add(d);
        self.last_move = Some(at);
        let direction = if self.moved > 0 {
            AxisDirection::Forward
        } else {
            AxisDirection::Backward
        };
        let moved = self.moved.unsigned_abs();
        let press = u64::from(s.press_threshold);
        let hold = u64::from(s.hold_threshold);
        let step = match self.press {
            None if moved >= press => TurnStep::Press,
            Some((p, _)) if p != direction && moved >= press => TurnStep::Reverse,
            Some((p, _)) if p == direction && moved >= hold => TurnStep::Hold,
            _ => return TurnStep::None,
        };
        self.press = Some((direction, TimeUs(at.0.saturating_add(release_after))));
        self.moved = 0;
        step
    }
}

#[derive(Clone, Debug)]
struct AxisState {
    source: SourceId,
    control: ControlId,
    lane: Lane,
    mode: AxisMode,
    last: Option<i32>,
    turn: AxisTurn,
}

impl AxisState {
    fn movement(&mut self, value: i32) -> i64 {
        match self.mode {
            AxisMode::Absolute { wrap } => match self.last.replace(value) {
                None => 0,
                Some(prev) => wrapped(i64::from(value) - i64::from(prev), wrap),
            },
            AxisMode::Relative => i64::from(value),
        }
    }

    fn clear(&mut self) {
        self.last = None;
        self.turn.clear();
    }
}

fn wrapped(d: i64, wrap: u32) -> i64 {
    if wrap == 0 {
        return d;
    }
    let wrap = i64::from(wrap);
    let d = d.rem_euclid(wrap);
    if d > wrap / 2 { d - wrap } else { d }
}

#[derive(Clone, Debug)]
pub struct ConversionState {
    sources: Vec<SourceState>,
    axes: Vec<AxisState>,
    held: [u32; LANE_COUNT],
}

impl ConversionState {
    pub fn init(device: &DeviceProfile, start: &InputStart) -> Result<Self, EvalError> {
        let over = |per: fn(&crate::SourceProfile) -> usize, each: usize, all: usize| {
            device.sources.iter().any(|s| per(s) > each)
                || device.sources.iter().map(per).sum::<usize>() > all
        };
        if over(|s| s.bindings.len(), MAX_BINDINGS_PER_SOURCE, MAX_BINDINGS)
            || over(|s| s.axes.len(), MAX_AXES_PER_SOURCE, MAX_AXES)
        {
            return Err(EvalError::TooManyBindings);
        }
        let mut sources = Vec::with_capacity(device.sources.len());
        let mut axes = Vec::new();
        for (index, profile) in device.sources.iter().enumerate() {
            let source = SourceId(u16::try_from(index).unwrap_or(u16::MAX));
            let mut controls: Vec<ControlId> = profile
                .bindings
                .iter()
                .map(|b| b.control)
                .chain(profile.axes.iter().map(|a| a.control))
                .collect();
            controls.sort_unstable();
            if let Some(control) = controls.windows(2).find_map(|w| match w {
                [a, b] if a == b => Some(*a),
                _ => None,
            }) {
                return Err(EvalError::DuplicateBinding { source, control });
            }
            let mut bindings: Vec<(ControlId, Lane)> = profile
                .bindings
                .iter()
                .map(|b| (b.control, b.lane))
                .collect();
            bindings.sort_unstable_by_key(|&(control, _)| control);
            let pressed = vec![false; bindings.len()];
            let mut own: Vec<(ControlId, usize)> = profile
                .axes
                .iter()
                .enumerate()
                .map(|(i, a)| (a.control, axes.len() + i))
                .collect();
            own.sort_unstable();
            let mut lanes = [0_u16; LANE_COUNT];
            let bound = profile.bindings.iter().map(|b| b.lane);
            for lane in bound.chain(profile.axes.iter().map(|a| a.lane)) {
                if let Some(n) = lanes.get_mut(lane.index()) {
                    *n = n.saturating_add(1);
                }
            }
            sources.push(SourceState {
                bindings,
                pressed,
                axes: own,
                controls: lanes,
            });
            axes.extend(profile.axes.iter().map(|a| AxisState {
                source,
                control: a.control,
                lane: a.lane,
                mode: a.scratch.mode,
                last: None,
                turn: AxisTurn::new(a.scratch),
            }));
        }
        let mut state = Self {
            sources,
            axes,
            held: [0; LANE_COUNT],
        };
        state.take_start(start);
        Ok(state)
    }

    fn take_start(&mut self, start: &InputStart) {
        for &(source, control, value) in &start.held {
            if let Some(i) = self.axis_of(source, control) {
                if let Some(a) = self.axes.get_mut(i) {
                    a.last = Some(value);
                }
                continue;
            }
            self.set(source, control, value != 0);
        }
    }

    #[must_use]
    #[expect(
        clippy::indexing_slicing,
        reason = "`Lane::index` is below LANE_COUNT, the length of `held`"
    )]
    pub fn is_held(&self, lane: Lane) -> bool {
        self.held[lane.index()] > 0
    }

    #[must_use]
    pub fn is_pressed(&self, input: PressInput) -> bool {
        if let Some(i) = self.axis_of(input.source, input.control) {
            return self
                .axes
                .get(i)
                .and_then(|a| a.turn.pressed())
                .is_some_and(|(d, _)| Some(d) == input.direction);
        }
        let Some(state) = self.sources.get(input.source.index()) else {
            return false;
        };
        state
            .bindings
            .binary_search_by_key(&input.control, |&(c, _)| c)
            .ok()
            .and_then(|i| state.pressed.get(i))
            .is_some_and(|&p| p)
    }

    #[must_use]
    pub fn next_release(&self) -> Option<(TimeUs, Lane, usize)> {
        self.axes
            .iter()
            .enumerate()
            .filter_map(|(i, a)| a.turn.pressed().map(|(_, t)| (t, a.lane, i)))
            .min()
    }

    pub fn release_due(&mut self, axis: usize) -> Option<LaneEdge> {
        let a = self.axes.get_mut(axis)?;
        if !a.turn.release() {
            return None;
        }
        let lane = a.lane;
        self.unhold(lane)
    }

    pub fn apply(&mut self, ev: &PhysicalInputEvent, at: TimeUs) -> Edges {
        let mut edges = Edges::new();
        match ev.kind {
            InputKind::Control { control, value } => {
                if let Some(i) = self.axis_of(ev.source, control) {
                    self.axis_report(i, value, at, &mut edges);
                } else if let Some(edge) = self.set(ev.source, control, value != 0) {
                    edges.push(edge);
                }
            }
            InputKind::Disconnected => self.disconnect(ev.source, &mut edges),
        }
        edges
    }

    fn axis_of(&self, source: SourceId, control: ControlId) -> Option<usize> {
        let own = &self.sources.get(source.index())?.axes;
        let k = own.binary_search_by_key(&control, |&(c, _)| c).ok()?;
        own.get(k).map(|&(_, i)| i)
    }

    fn disconnect(&mut self, source: SourceId, edges: &mut Edges) {
        let Some(own) = self.sources.get(source.index()) else {
            return;
        };
        for k in 0..own.axes.len() {
            #[expect(
                clippy::indexing_slicing,
                reason = "`source` was found above and the loop keeps `k` below its axis count"
            )]
            let i = self.sources[source.index()].axes[k].1;
            #[expect(
                clippy::indexing_slicing,
                reason = "`axis_of` returns, and the evaluator passes, an index built into `axes` at construction"
            )]
            let a = &mut self.axes[i];
            let was_pressed = a.turn.pressed().is_some();
            let lane = a.lane;
            a.clear();
            if was_pressed && let Some(edge) = self.unhold(lane) {
                edges.push(edge);
            }
        }
        let Some(state) = self.sources.get_mut(source.index()) else {
            return;
        };
        for (pressed, &(_, lane)) in state.pressed.iter_mut().zip(&state.bindings) {
            if std::mem::replace(pressed, false) {
                #[expect(
                    clippy::indexing_slicing,
                    reason = "`Lane::index` is below LANE_COUNT, the length of `held`"
                )]
                let held = &mut self.held[lane.index()];
                *held -= 1;
                if *held == 0 {
                    edges.push(LaneEdge::Release(lane));
                }
            }
        }
    }

    fn axis_report(&mut self, i: usize, value: i32, at: TimeUs, edges: &mut Edges) {
        #[expect(
            clippy::indexing_slicing,
            reason = "`axis_of` returns, and the evaluator passes, an index built into `axes` at construction"
        )]
        let a = &mut self.axes[i];
        let d = a.movement(value);
        let (lane, source, control) = (a.lane, a.source, a.control);
        let step = a.turn.step(d, at);
        let input = PressInput {
            source,
            control,
            direction: a.turn.pressed().map(|(direction, _)| direction),
            directional: true,
        };
        match step {
            TurnStep::None | TurnStep::Hold => {}
            TurnStep::Press => edges.push(self.hold(lane, input)),
            TurnStep::Reverse => {
                if let Some(edge) = self.unhold(lane) {
                    edges.push(edge);
                }
                edges.push(self.hold(lane, input));
            }
        }
    }

    fn hold(&mut self, lane: Lane, input: PressInput) -> LaneEdge {
        #[expect(
            clippy::indexing_slicing,
            reason = "`Lane::index` is below LANE_COUNT, the length of `held`"
        )]
        let held = &mut self.held[lane.index()];
        *held += 1;
        if *held == 1 {
            LaneEdge::Press(lane, input)
        } else {
            LaneEdge::Turn(lane, input)
        }
    }

    fn unhold(&mut self, lane: Lane) -> Option<LaneEdge> {
        #[expect(
            clippy::indexing_slicing,
            reason = "`Lane::index` is below LANE_COUNT, the length of `held`"
        )]
        let held = &mut self.held[lane.index()];
        *held -= 1;
        (*held == 0).then_some(LaneEdge::Release(lane))
    }

    fn set(&mut self, source: SourceId, control: ControlId, pressed: bool) -> Option<LaneEdge> {
        let state = self.sources.get_mut(source.index())?;
        let i = state
            .bindings
            .binary_search_by_key(&control, |&(c, _)| c)
            .ok()?;
        #[expect(
            clippy::indexing_slicing,
            reason = "`i` is a binding's position, and `pressed` has one entry per binding"
        )]
        let was = &mut state.pressed[i];
        if *was == pressed {
            return None;
        }
        *was = pressed;
        #[expect(clippy::indexing_slicing, reason = "`i` is a binding's position")]
        let lane = state.bindings[i].1;
        let controls = state.controls.get(lane.index()).copied().unwrap_or(0);
        if pressed {
            let input = PressInput {
                source,
                control,
                direction: None,
                directional: controls >= 2,
            };
            Some(self.hold(lane, input))
        } else {
            self.unhold(lane)
        }
    }
}
