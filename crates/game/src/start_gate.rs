#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use ::audio::AudioEngine;
use bms_model::TimeUs;
use input::{GateState, SourceSet, StartGate};

use crate::driver::{AdjustDriver, InputPump};
use crate::live::InputWaitError;

pub(crate) struct SessionPump<'a> {
    pub(crate) sources: &'a mut SourceSet,
    pub(crate) now: TimeUs,
    pub(crate) display_offset_us: i64,
}

impl InputPump for SessionPump<'_> {
    fn request_fence(&mut self, n: u64) {
        let at = self.sources.presentation_time(self.now);
        if let Some(tap) = self.sources.adjustment_mut() {
            tap.fence(n, at);
        }
    }

    fn wake(&mut self) {
        let at = self.sources.presentation_time(self.now);
        self.sources.tick_presentation(at);
    }

    fn display_offset_us(&self) -> i64 {
        self.display_offset_us
    }

    fn park(&mut self) -> Result<(), InputWaitError> {
        Err(InputWaitError::Timeout)
    }
}

#[derive(Debug)]
pub(crate) struct ScriptedGate<'a> {
    gate: StartGate,
    commit_at: TimeUs,
    pending: Option<u32>,
    pub(crate) adjust: &'a mut AdjustDriver,
}

impl<'a> ScriptedGate<'a> {
    pub(crate) const fn new(
        gate: StartGate,
        commit_at: TimeUs,
        adjust: &'a mut AdjustDriver,
    ) -> Self {
        Self {
            gate,
            commit_at,
            pending: None,
            adjust,
        }
    }

    pub(crate) fn state(&self) -> GateState {
        self.gate.state()
    }

    pub(crate) const fn opened(&mut self, generation: u32) {
        self.pending = Some(generation);
    }

    pub(crate) fn cancelled(&mut self, generation: u32) {
        if self.pending == Some(generation) {
            self.pending = None;
        }
    }

    pub(crate) fn settle(&self, generation: u32) -> bool {
        let _ = self.gate.cancel();
        self.gate.state()
            == GateState {
                generation,
                phase: input::GatePhase::Committed,
            }
    }

    pub(crate) fn hold(&self, engine: &mut AudioEngine) {
        if self.pending.is_some() {
            engine.hold_transport(self.commit_at);
        }
    }

    pub(crate) fn admit(&mut self) -> bool {
        self.pending
            .take()
            .is_some_and(|generation| self.gate.commit(generation))
    }

    pub(crate) fn drain(&mut self, input: &mut SessionPump<'_>) {
        self.adjust.pump(input);
    }
}
