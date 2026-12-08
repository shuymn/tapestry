#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{Speed, TimeUs};
use input::{AdjustmentReceiver, AdjustmentTap, Ingress, TapError, TapEvent, adjustment_queue};

use crate::adjust_keys::AdjustmentPlan;
use crate::adjustment::{
    Acceptance, Adjustment, AttachError, Augmented, Diagnostics, Event, Head, NoTempo, Observation,
    PresentationReader, PresentationSnapshot, PresentationWriter, presentation_link,
};
use crate::attempt::PreparationRefusal;
use crate::decision::{Served, Verdict};
use crate::hispeed::{CoverKind, PlayOptions, PlayOptionsError};
use crate::live::InputWaitError;
use crate::session::Loaded;
use crate::tempo::AttemptTempo;
use crate::turntable::ScratchDevice;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CoverRefused {
    #[error("an attempt is attached")]
    Attached,
    #[error(transparent)]
    Invalid(PlayOptionsError),
}

pub type IngressDrain<'a> = dyn FnMut(Option<Ingress>, &dyn Fn()) + 'a;

pub trait InputPump {
    fn request_fence(&mut self, n: u64);
    fn wake(&mut self);
    fn display_offset_us(&self) -> i64;
    fn with_ingress(&mut self, f: &mut IngressDrain<'_>) {
        f(None, &|| {});
    }
    fn look(&mut self) -> Verdict {
        Verdict::Continue
    }
    fn park(&mut self) -> Result<(), InputWaitError>;
}

#[derive(Debug)]
pub struct AdjustDriver {
    receiver: AdjustmentReceiver,
    plan: AdjustmentPlan,
    reducer: Adjustment,
    scratch: ScratchDevice,
    writer: PresentationWriter,
    tempo: Option<AttemptTempo>,
    offset: i64,
    fence_asked: u64,
    fence_answered: u64,
    at_fence: Option<(u64, Acceptance)>,
    hold_after: Option<u64>,
    holding: bool,
    attached: Option<(Speed, TimeUs)>,
    opening: bool,
    admitted: bool,
    next_epoch: u64,
    pending: Option<u64>,
    active: Option<u64>,
    failed: InputFailureCell,
}

#[derive(Clone, Debug, Default)]
pub struct InputFailureCell(std::sync::Arc<std::sync::OnceLock<InputWaitError>>);

impl InputFailureCell {
    #[must_use]
    pub fn get(&self) -> Option<InputWaitError> {
        self.0.get().copied()
    }

    fn latch(&self, e: InputWaitError) {
        let _ = self.0.set(e);
    }
}

impl AdjustDriver {
    pub fn new(
        plan: &AdjustmentPlan,
        options: PlayOptions,
        display_offset_us: i64,
    ) -> Result<(Self, AdjustmentTap, PresentationReader), TapError> {
        let (mut tap, receiver) = adjustment_queue(plan.bindings.clone())?;
        tap.set_active(true);
        let [start, select] = plan.panel_roles();
        tap.set_panel_roles(start, select);
        tap.set_tuning_controls(plan.tuning_controls());
        let reducer =
            Adjustment::new(options, plan.roles, TimeUs(0), display_offset_us).between_attempts();
        let (writer, reader) = presentation_link(&reducer.snapshot());
        Ok((
            Self {
                receiver,
                plan: plan.clone(),
                reducer,
                scratch: ScratchDevice::new(plan),
                writer,
                tempo: None,
                offset: display_offset_us,
                fence_asked: 0,
                fence_answered: 0,
                at_fence: None,
                hold_after: None,
                holding: false,
                attached: None,
                opening: false,
                admitted: true,
                next_epoch: 1,
                pending: None,
                active: None,
                failed: InputFailureCell::default(),
            },
            tap,
            reader,
        ))
    }

    #[must_use]
    pub fn drain(&mut self, display_offset_us: i64) -> bool {
        self.drain_gated(display_offset_us, None, &|| {})
    }

    fn drain_gated(
        &mut self,
        display_offset_us: i64,
        word: Option<Ingress>,
        between: &dyn Fn(),
    ) -> bool {
        if self.holding {
            return self.receiver.owed();
        }
        let stopped = std::cell::Cell::new(false);
        let Self {
            receiver,
            plan,
            reducer,
            scratch,
            writer,
            tempo,
            offset,
            fence_answered,
            at_fence,
            hold_after,
            opening,
            admitted,
            ..
        } = self;
        let hold_after = *hold_after;
        let cut = (display_offset_us != *offset).then(|| {
            *offset = display_offset_us;
            Augmented::Cut(display_offset_us)
        });
        let popped = std::iter::from_fn(|| if stopped.get() { None } else { receiver.pop() });
        let mut one = |o: input::TapObservation| -> Option<Augmented> {
            scratch.observe(&o);
            let phase = |head, generation| {
                Some(Augmented::Obs(Observation {
                    time: o.at,
                    seq: o.seq,
                    event: Event::Phase { head, generation },
                }))
            };
            match o.event {
                TapEvent::Opened { generation, origin } => {
                    *opening = false;
                    phase(
                        Head::Clock {
                            at: origin,
                            chart: TimeUs(0),
                        },
                        generation,
                    )
                }
                TapEvent::Fence(n) => {
                    *fence_answered = n;
                    if hold_after == Some(n) {
                        stopped.set(true);
                    }
                    let (_, acceptance) = at_fence.take_if(|(m, _)| *m == n)?;
                    Some(Augmented::Obs(Observation {
                        time: o.at,
                        seq: o.seq,
                        event: Event::Acceptance(acceptance),
                    }))
                }
                _ => plan.observation(&o).map(Augmented::Obs),
            }
        };
        let observed = popped.flat_map(|o| {
            let gated = matches!(
                o.event,
                TapEvent::Press(_) | TapEvent::Repeat(_) | TapEvent::Axis { .. } | TapEvent::Tick
            );
            let flip = word.filter(|_| gated).and_then(|w| {
                let valid = w.admits(o.ingress);
                between();
                (valid != *admitted).then(|| {
                    *admitted = valid;
                    Augmented::Obs(Observation {
                        time: o.at,
                        seq: o.seq,
                        event: Event::Ingress(valid),
                    })
                })
            });
            let stale = matches!(o.event, TapEvent::Release(_))
                && word.is_some_and(|w| !w.admits(o.ingress));
            let action = one(o).map(|a| match a {
                Augmented::Obs(Observation {
                    time,
                    seq,
                    event: Event::Release(c),
                }) if stale => Augmented::Obs(Observation {
                    time,
                    seq,
                    event: Event::StaleRelease(c),
                }),
                a => a,
            });
            [flip, action].into_iter().flatten()
        });
        let items = cut.into_iter().chain(observed);
        match tempo {
            Some(t) => reducer.take(items, t),
            None => reducer.take(items, &NoTempo),
        }
        reducer.set_scratch(scratch.input());
        reducer.publish(writer);
        if stopped.get() {
            self.hold_after = None;
            self.holding = true;
        }
        self.receiver.owed()
    }

    pub fn pump(&mut self, input: &mut impl InputPump) {
        let offset = input.display_offset_us();
        let mut owed = false;
        input.with_ingress(&mut |word, between| {
            owed = self.drain_gated(offset, word, between);
        });
        if owed {
            input.wake();
        }
    }

    fn wait_until(
        &mut self,
        input: &mut impl InputPump,
        done: impl Fn(&Self) -> bool,
    ) -> Result<(), InputWaitError> {
        self.wait_served(input, done).map(|_| ())
    }

    fn wait_served(
        &mut self,
        input: &mut impl InputPump,
        done: impl Fn(&Self) -> bool,
    ) -> Result<Served<()>, InputWaitError> {
        if let Some(e) = self.failed.get() {
            return Err(e);
        }
        loop {
            self.pump(input);
            if done(self) {
                return Ok(Served::Done(()));
            }
            let seen = input.look();
            if seen.leaves() {
                return Ok(Served::Left(seen));
            }
            if let Err(e) = input.park() {
                self.failed.latch(e);
                return Err(e);
            }
        }
    }

    #[must_use]
    pub fn failure(&self) -> Option<InputWaitError> {
        self.failed.get()
    }

    #[must_use]
    pub fn failure_cell(&self) -> InputFailureCell {
        self.failed.clone()
    }

    pub fn fence(&mut self, input: &mut impl InputPump) -> Result<(), InputWaitError> {
        self.fence_with(None, input)
    }

    fn fence_with(
        &mut self,
        acceptance: Option<Acceptance>,
        input: &mut impl InputPump,
    ) -> Result<(), InputWaitError> {
        self.fence_served(acceptance, input).map(|_| ())
    }

    fn fence_served(
        &mut self,
        acceptance: Option<Acceptance>,
        input: &mut impl InputPump,
    ) -> Result<Served<()>, InputWaitError> {
        if let Some(e) = self.failed.get() {
            return Err(e);
        }
        let n = self.fence_asked.wrapping_add(1);
        self.fence_asked = n;
        self.at_fence = acceptance.map(|a| (n, a));
        input.request_fence(n);
        let waited = self.wait_served(input, |d| d.fence_answered == n);
        self.at_fence = None;
        waited
    }

    pub fn close_acceptance(&mut self, input: &mut impl InputPump) -> Result<(), InputWaitError> {
        self.fence_with(Some(Acceptance::Closed), input)
    }

    pub fn close_provisionally(
        &mut self,
        input: &mut impl InputPump,
    ) -> Result<(), InputWaitError> {
        self.hold_after = Some(self.fence_asked.wrapping_add(1));
        let closed = self.fence_served(Some(Acceptance::Closed), input);
        if !matches!(closed, Ok(Served::Done(()))) {
            self.hold_after = None;
            self.holding = false;
        }
        closed.map(|_| ())
    }

    pub fn commit_close(&mut self, input: &mut impl InputPump) {
        self.holding = false;
        self.pump(input);
    }

    pub fn reverse_close(&mut self, input: &mut impl InputPump) {
        self.holding = false;
        let (time, seq) = self.reducer.last().unwrap_or((TimeUs(i64::MIN), 0));
        let reopen = Observation {
            time,
            seq,
            event: Event::Acceptance(Acceptance::Open),
        };
        match &self.tempo {
            Some(t) => self.reducer.take([Augmented::Obs(reopen)], t),
            None => self.reducer.take([Augmented::Obs(reopen)], &NoTempo),
        }
        self.pump(input);
    }

    pub fn reopen_acceptance(&mut self, input: &mut impl InputPump) -> Result<(), InputWaitError> {
        self.fence_with(Some(Acceptance::Open), input)
    }

    pub fn enter_closing(&mut self, at: TimeUs) {
        self.reducer.end_at(at);
        self.reducer.publish(&mut self.writer);
    }

    #[must_use]
    pub const fn accepting(&self) -> bool {
        self.reducer.accepting()
    }

    #[must_use]
    pub const fn accepted(&self) -> u64 {
        self.reducer.accepted()
    }

    pub fn before_opening(&mut self, input: &mut impl InputPump) -> Result<(), InputWaitError> {
        self.wait_until(input, |d| !d.opening)?;
        self.opening = true;
        Ok(())
    }

    pub const fn no_opening(&mut self) {
        self.opening = false;
    }

    pub fn enter_attempt(
        &mut self,
        opens_at: Option<TimeUs>,
        input: &mut impl InputPump,
    ) -> Result<(), InputWaitError> {
        self.enter_attempt_served(opens_at, input).map(|_| ())
    }

    pub fn enter_attempt_served(
        &mut self,
        opens_at: Option<TimeUs>,
        input: &mut impl InputPump,
    ) -> Result<Served<()>, InputWaitError> {
        if let Served::Left(seen) = self.fence_served(Some(Acceptance::Open), input)? {
            return Ok(Served::Left(seen));
        }
        match &self.tempo {
            Some(t) => self.reducer.enter_attempt(opens_at, t),
            None => self.reducer.enter_attempt(opens_at, &NoTempo),
        }
        self.tempo = None;
        self.attached = None;
        self.invalidate();
        self.reducer.set_epoch(0);
        self.pump(input);
        Ok(Served::Done(()))
    }

    pub fn attach(
        &mut self,
        tempo: AttemptTempo,
        opens_at: TimeUs,
        input: &mut impl InputPump,
    ) -> Result<u64, Result<AttachError, InputWaitError>> {
        self.fence(input).map_err(Err)?;
        self.attach_fenced(tempo, opens_at, input)
    }

    fn attach_fenced(
        &mut self,
        tempo: AttemptTempo,
        opens_at: TimeUs,
        input: &mut impl InputPump,
    ) -> Result<u64, Result<AttachError, InputWaitError>> {
        let speed = tempo.speed();
        let references = tempo.references().ok();
        let attached = self.reducer.attach(opens_at, references, speed, &tempo);
        self.attached_as(attached, tempo, opens_at, input)
    }

    fn attached_as(
        &mut self,
        attached: Result<(), AttachError>,
        tempo: AttemptTempo,
        opens_at: TimeUs,
        input: &mut impl InputPump,
    ) -> Result<u64, Result<AttachError, InputWaitError>> {
        self.attached = attached.is_ok().then(|| (tempo.speed(), opens_at));
        self.tempo = Some(tempo);
        let epoch = self.next_epoch;
        self.next_epoch = epoch.wrapping_add(1);
        self.reducer.set_epoch(epoch);
        self.pump(input);
        attached.map_err(Ok)?;
        self.pending = Some(epoch);
        Ok(epoch)
    }

    pub fn scene_changed(&mut self, input: &mut impl InputPump) -> Result<(), InputWaitError> {
        self.fence_with(Some(Acceptance::Panels), input)?;
        let (time, seq) = self.reducer.last().unwrap_or((TimeUs(i64::MIN), 0));
        let ownership = Observation {
            time,
            seq,
            event: Event::Ownership,
        };
        match &self.tempo {
            Some(t) => self
                .reducer
                .feed([Augmented::Obs(ownership)], t, &mut self.writer),
            None => self
                .reducer
                .feed([Augmented::Obs(ownership)], &NoTempo, &mut self.writer),
        }
        Ok(())
    }

    #[must_use]
    pub const fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub const fn prepared(&mut self) -> Option<u64> {
        if let Some(e) = self.pending.take() {
            self.active = Some(e);
        }
        self.active
    }

    #[must_use]
    pub const fn active(&self) -> Option<u64> {
        self.active
    }

    pub const fn invalidate(&mut self) {
        self.pending = None;
        self.active = None;
    }

    #[must_use]
    pub const fn tempo(&self) -> Option<&AttemptTempo> {
        self.tempo.as_ref()
    }

    #[must_use]
    pub const fn options(&self) -> PlayOptions {
        self.reducer.options()
    }

    pub fn set_cover_on(&mut self, kind: CoverKind, on: bool) -> Result<(), CoverRefused> {
        if self.has_pending() {
            return Err(CoverRefused::Attached);
        }
        self.reducer
            .set_cover_on(kind, on)
            .map_err(CoverRefused::Invalid)?;
        self.reducer.publish(&mut self.writer);
        Ok(())
    }

    pub fn set_options(&mut self, options: PlayOptions) -> Result<(), CoverRefused> {
        if self.has_pending() {
            return Err(CoverRefused::Attached);
        }
        self.reducer.set_options(options);
        self.reducer.publish(&mut self.writer);
        Ok(())
    }

    #[must_use]
    pub fn snapshot(&self) -> PresentationSnapshot {
        self.reducer.snapshot()
    }

    #[must_use]
    pub fn opened(&self, generation: u32) -> Option<replay::StartTuning> {
        self.reducer
            .opened()
            .filter(|s| s.generation == generation)
            .map(PresentationSnapshot::start_tuning)
    }

    #[must_use]
    pub const fn diagnostics(&self) -> Diagnostics {
        self.reducer.diagnostics()
    }

    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.receiver.dropped()
    }
}

impl AdjustDriver {
    pub fn begin_presentation(
        &mut self,
        loaded: &Loaded,
        input: &mut impl InputPump,
    ) -> Result<Option<PreparationRefusal>, InputWaitError> {
        if self.has_pending() {
            return Ok(None);
        }
        self.enter_attempt(Some(loaded.opens_at()), input)?;
        self.attach_loaded(loaded, input)
    }

    pub fn attach_loaded(
        &mut self,
        loaded: &Loaded,
        input: &mut impl InputPump,
    ) -> Result<Option<PreparationRefusal>, InputWaitError> {
        refusal(
            loaded,
            self.attach(loaded.attempt_tempo(), loaded.opens_at(), input),
        )
    }

    pub fn attach_loaded_served(
        &mut self,
        loaded: &Loaded,
        input: &mut impl InputPump,
    ) -> Result<Served<Option<PreparationRefusal>>, InputWaitError> {
        if let Served::Left(seen) = self.fence_served(None, input)? {
            return Ok(Served::Left(seen));
        }
        let attached = self.attach_fenced(loaded.attempt_tempo(), loaded.opens_at(), input);
        refusal(loaded, attached).map(Served::Done)
    }

    pub fn refresh_presentation(
        &mut self,
        loaded: &Loaded,
        input: &mut impl InputPump,
    ) -> Result<Option<PreparationRefusal>, InputWaitError> {
        if self.has_pending() {
            return Ok(None);
        }
        self.fence(input)?;
        let tempo = loaded.attempt_tempo();
        let opens_at = loaded.opens_at();
        let speed = tempo.speed();
        let attached = if self.attached == Some((speed, opens_at)) {
            Ok(())
        } else {
            let references = tempo.references().ok();
            self.reducer.resolve(opens_at, references, speed, &tempo)
        };
        refusal(loaded, self.attached_as(attached, tempo, opens_at, input))
    }
}

fn refusal(
    loaded: &Loaded,
    attached: Result<u64, Result<AttachError, InputWaitError>>,
) -> Result<Option<PreparationRefusal>, InputWaitError> {
    match attached {
        Ok(_) => Ok(None),
        Err(Ok(why)) => Ok(Some(PreparationRefusal {
            location: Some(loaded.path().display().to_string()),
            reason: format!(
                "Floating hi-speed cannot be solved for this chart ({why}); \
                 play it in Classic (player.toml [hispeed] mode = \"classic\")"
            ),
        })),
        Err(Err(e)) => Err(e),
    }
}
