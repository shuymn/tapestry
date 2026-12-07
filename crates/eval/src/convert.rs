//! Input conversion: physical control changes to lane press and release
//! edges, including the analog scratch conversion of axes.

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{LANE_COUNT, Lane, TimeUs};

use crate::EvalError;
use crate::input::{
    AxisMode, ControlId, DeviceProfile, InputKind, InputStart, MAX_AXES, MAX_AXES_PER_SOURCE,
    MAX_BINDINGS, MAX_BINDINGS_PER_SOURCE, PhysicalInputEvent, ScratchSettings, SourceId,
};

/// A lane's state change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneEdge {
    /// The lane went from released to pressed, by `PressInput`.
    Press(Lane, PressInput),
    /// The lane went from pressed to released.
    Release(Lane),
    /// A control pressed the lane, or an axis turned the other way, while
    /// another control kept it held: no change of the lane's state, but an
    /// input a directional scratch end reads (design.md "LN Judgment
    /// Modes").
    Turn(Lane, PressInput),
}

/// Which input pressed a lane: the control, and for an axis the direction
/// it turned. Two presses with the same `PressInput` are the same input
/// again; any other is another input, which ends a directional scratch
/// charge note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PressInput {
    /// The source.
    pub source: SourceId,
    /// The button or axis.
    pub control: ControlId,
    /// For an axis, the direction it turned; `None` for a button.
    pub direction: Option<AxisDirection>,
    /// Whether a charge note's end on this lane is directional: pressed on
    /// an axis, or by a source with two or more controls bound to the lane.
    pub directional: bool,
}

/// The edges one input produced, in order: a disconnect releases each lane
/// at most once, and a control change touches one lane, which an axis
/// reversing direction releases and presses again.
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
        // At most one edge per lane, or two on one lane: never more than
        // there are lanes.
        if let Some(slot) = self.items.get_mut(self.len) {
            *slot = edge;
            self.len += 1;
        }
    }

    /// The edges as a slice.
    #[must_use]
    #[expect(
        clippy::indexing_slicing,
        reason = "`push` keeps `len` at most the capacity"
    )]
    pub fn as_slice(&self) -> &[LaneEdge] {
        &self.items[..self.len]
    }
}

/// One source's bound buttons, sorted by control, and which are pressed.
#[derive(Clone, Debug)]
struct SourceState {
    bindings: Vec<(ControlId, Lane)>,
    pressed: Vec<bool>,
    /// The source's axes sorted by control, with their index in
    /// [`ConversionState::axes`].
    axes: Vec<(ControlId, usize)>,
    /// How many controls, buttons and axes, the source binds to each lane.
    controls: [u16; LANE_COUNT],
}

/// Which way an axis moved: toward higher values (or a positive relative
/// report), or lower.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisDirection {
    /// Toward higher values.
    Forward,
    /// Toward lower values.
    Backward,
}

/// What one movement did to an axis's press ([`AxisTurn::step`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnStep {
    /// Nothing: below the threshold, or no movement.
    None,
    /// It pressed, from released.
    Press,
    /// It turned the other way while pressed: a release and a new press.
    Reverse,
    /// It kept its press, the release later.
    Hold,
}

/// The analog scratch rule past an axis's movement (design.md "Analog
/// Scratch"): the press and hold thresholds, the direction it presses in
/// and its release deadline. The conversion runs it on each bound axis;
/// anything else that needs the direction the lane is pressed in steps
/// its own with the same movements. Allocation-free.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AxisTurn {
    settings: ScratchSettings,
    /// Movement since the last press, hold or change of direction, signed
    /// forward.
    moved: i64,
    /// When the axis last moved.
    last_move: Option<TimeUs>,
    /// The direction it presses in and its pending release deadline,
    /// while it presses its lane.
    press: Option<(AxisDirection, TimeUs)>,
}

impl AxisTurn {
    /// Released, with `settings`' thresholds and release time (its mode is
    /// the movement's, which the caller has taken).
    #[must_use]
    pub const fn new(settings: ScratchSettings) -> Self {
        Self {
            settings,
            moved: 0,
            last_move: None,
            press: None,
        }
    }

    /// The direction it presses in and its release deadline, while it
    /// presses. The press lasts until the deadline, where the conversion
    /// releases it ([`release`](Self::release)).
    #[must_use]
    pub const fn pressed(&self) -> Option<(AxisDirection, TimeUs)> {
        self.press
    }

    /// Released at its deadline: whether it was pressed.
    pub const fn release(&mut self) -> bool {
        let was = self.press.take().is_some();
        self.moved = 0;
        was
    }

    /// Back to released, as after a disconnect.
    pub const fn clear(&mut self) {
        self.moved = 0;
        self.last_move = None;
        self.press = None;
    }

    /// One signed movement `d` (forward positive) at `at`.
    pub fn step(&mut self, d: i64, at: TimeUs) -> TurnStep {
        if d == 0 {
            return TurnStep::None;
        }
        let s = self.settings;
        let release_after = i64::from(s.release_after_us);
        // Movement adds up only in one direction and without a pause
        // longer than the release time.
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
        // `moved` is at least 1 here, so a threshold of 0 acts as 1.
        let press = u64::from(s.press_threshold);
        let hold = u64::from(s.hold_threshold);
        let step = match self.press {
            None if moved >= press => TurnStep::Press,
            Some((p, _)) if p != direction && moved >= press => TurnStep::Reverse,
            Some((p, _)) if p == direction && moved >= hold => TurnStep::Hold,
            _ => return TurnStep::None,
        };
        // A press, a reversal or a hold: the release moves later.
        self.press = Some((direction, TimeUs(at.0.saturating_add(release_after))));
        self.moved = 0;
        step
    }
}

/// One bound axis's scratch conversion.
#[derive(Clone, Debug)]
struct AxisState {
    source: SourceId,
    control: ControlId,
    lane: Lane,
    mode: AxisMode,
    /// The last absolute report; `None` until the first.
    last: Option<i32>,
    turn: AxisTurn,
}

impl AxisState {
    /// The movement a report means.
    fn movement(&mut self, value: i32) -> i64 {
        match self.mode {
            AxisMode::Absolute { wrap } => match self.last.replace(value) {
                // The first report only says where the axis is.
                None => 0,
                Some(prev) => wrapped(i64::from(value) - i64::from(prev), wrap),
            },
            AxisMode::Relative => i64::from(value),
        }
    }

    /// Back to released and unknown, as after a disconnect.
    fn clear(&mut self) {
        self.last = None;
        self.turn.clear();
    }
}

/// `d` taken the short way round a revolution of `wrap` positions:
/// within `(−wrap/2, wrap/2]`; unchanged when `wrap` is 0.
fn wrapped(d: i64, wrap: u32) -> i64 {
    if wrap == 0 {
        return d;
    }
    let wrap = i64::from(wrap);
    let d = d.rem_euclid(wrap);
    if d > wrap / 2 { d - wrap } else { d }
}

/// Which bound controls are pressed, and so which lanes are held.
///
/// A lane is held while any control bound to it is pressed (several
/// controls, of one source or of several, may play one lane; a button and
/// an axis on one lane combine the same way). A press of a control already
/// pressed (such as a key's auto-repeat) and a release of a control not
/// pressed change nothing. Unbound controls are ignored.
///
/// A bound axis presses and releases its lane by the scratch conversion of
/// [`ScratchSettings`]; its pending release deadlines take part in the
/// evaluator's scan ([`next_release`](Self::next_release)).
#[derive(Clone, Debug)]
pub struct ConversionState {
    sources: Vec<SourceState>,
    axes: Vec<AxisState>,
    held: [u32; LANE_COUNT],
}

impl ConversionState {
    /// The state at the start of a play: every button in `start` that is
    /// bound starts pressed, without a press edge, and every absolute axis
    /// in `start` starts at its value, released.
    ///
    /// # Errors
    ///
    /// [`EvalError::TooManyBindings`] when the profile binds more than the
    /// limits, checked before anything is allocated for it, and
    /// [`EvalError::DuplicateBinding`] when a source binds one control
    /// twice, as buttons, axes, or both.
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

    /// Takes `start`'s held controls, as from released.
    fn take_start(&mut self, start: &InputStart) {
        for &(source, control, value) in &start.held {
            if let Some(i) = self.axis_of(source, control) {
                // Only an absolute axis reads it.
                if let Some(a) = self.axes.get_mut(i) {
                    a.last = Some(value);
                }
                continue;
            }
            // Held controls start pressed; no edge is reported for them.
            self.set(source, control, value != 0);
        }
    }

    /// Whether `lane` is held.
    #[must_use]
    #[expect(
        clippy::indexing_slicing,
        reason = "`Lane::index` is below LANE_COUNT, the length of `held`"
    )]
    pub fn is_held(&self, lane: Lane) -> bool {
        self.held[lane.index()] > 0
    }

    /// The earliest pending scratch release: its deadline, its lane, and
    /// the axis to pass to [`release_due`](Self::release_due). Ties go to
    /// the lower lane, then to the axis bound first (by source, then in
    /// the order of its bindings).
    #[must_use]
    pub fn next_release(&self) -> Option<(TimeUs, Lane, usize)> {
        self.axes
            .iter()
            .enumerate()
            .filter_map(|(i, a)| a.turn.pressed().map(|(_, t)| (t, a.lane, i)))
            .min()
    }

    /// Releases axis `axis` at its pending deadline, which the evaluator
    /// reached ([`next_release`](Self::next_release)), and returns the lane
    /// edge it caused, if any. An axis with no pending release changes
    /// nothing.
    pub fn release_due(&mut self, axis: usize) -> Option<LaneEdge> {
        let a = self.axes.get_mut(axis)?;
        if !a.turn.release() {
            return None;
        }
        let lane = a.lane;
        self.unhold(lane)
    }

    /// Applies one input, at evaluation time `at`, and returns the lane
    /// edges it caused.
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

    /// The index in `axes` of `control` of `source`, if it is a bound
    /// axis: a binary search of the source's few axes.
    fn axis_of(&self, source: SourceId, control: ControlId) -> Option<usize> {
        let own = &self.sources.get(source.index())?.axes;
        let k = own.binary_search_by_key(&control, |&(c, _)| c).ok()?;
        own.get(k).map(|&(_, i)| i)
    }

    /// Releases every control of `source` and clears its axes.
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

    /// One report of axis `i` at `at`.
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
            // A reversal is a new press.
            TurnStep::Reverse => {
                if let Some(edge) = self.unhold(lane) {
                    edges.push(edge);
                }
                edges.push(self.hold(lane, input));
            }
        }
    }

    /// One more control, `input`, holds `lane`: a press edge if it was
    /// released, else a turn.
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

    /// One control fewer holds `lane`: a release edge if none is left.
    fn unhold(&mut self, lane: Lane) -> Option<LaneEdge> {
        #[expect(
            clippy::indexing_slicing,
            reason = "`Lane::index` is below LANE_COUNT, the length of `held`"
        )]
        let held = &mut self.held[lane.index()];
        *held -= 1;
        (*held == 0).then_some(LaneEdge::Release(lane))
    }

    /// Sets one button and returns the lane edge it caused, if any.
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
