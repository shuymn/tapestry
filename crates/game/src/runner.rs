use ::audio::{AudioOutput, OutputError, RecordingOutput, SimDevice};
use bms_model::{Chart, TimeSource, TimeUs, VirtualClock};
use eval::{DeviceProfile, JudgeEvent};
use input::{InputAdapter, ScriptedInput, SourceSet};
use replay::Incomplete;
use rules::RulePreset;

use crate::logic::{AbortCause, EventSink, Logic, LogicConfig, LogicError, Record};
use crate::render::{PlayView, RenderSide};
use crate::sound::{AudioQueue, RunnerAudio, Wakes, audio_link};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    Complete,
    Aborted(AbortCause),
    OutputFailed(OutputError),
    HandoffStalled,
}

pub const HANDOFF_WAKES: u32 = 4;

pub struct Runner<'a, O = RecordingOutput<SimDevice>> {
    clock: VirtualClock,
    sources: SourceSet,
    script: ScriptedInput,
    logic: Logic<'a>,
    render: RenderSide,
    audio: RunnerAudio<O>,
    sounds: AudioQueue,
    stream: Vec<JudgeEvent>,
    effects: Vec<JudgeEvent>,
}

impl<O> std::fmt::Debug for Runner<'_, O> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runner")
            .field("now", &self.clock.now())
            .field("logic", &self.logic)
            .field("stream", &self.stream.len())
            .field("effects", &self.effects.len())
            .finish_non_exhaustive()
    }
}

impl<'a, O: AudioOutput + Wakes> Runner<'a, O> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        chart: &'a Chart,
        rule: &'a RulePreset,
        device: &'a DeviceProfile,
        mut sources: SourceSet,
        mut script: ScriptedInput,
        config: LogicConfig,
        start: TimeUs,
        audio: RunnerAudio<O>,
    ) -> Result<Self, LogicError> {
        let Some(before) = start.0.checked_sub(1) else {
            return Err(LogicError::StartAtMinimum);
        };
        let clock = VirtualClock::new(start);
        script.poll(TimeUs(before), &mut sources);
        let input_start = sources.open_recording(start);
        let readers = sources.take_readers();
        let sinks: Vec<Box<dyn EventSink + Send + 'a>> = Vec::new();
        let (mut logic, render) =
            Logic::new(chart, rule, device, &input_start, readers, config, sinks)?;
        let capacity = logic.max_events();
        let (sink, sounds) = audio_link(capacity);
        logic.add_sink(Box::new(sink));
        Ok(Self {
            clock,
            sources,
            script,
            logic,
            render,
            audio,
            sounds,
            stream: Vec::with_capacity(capacity),
            effects: Vec::with_capacity(capacity),
        })
    }

    pub fn run_to_end(&mut self, step: TimeUs) -> RunOutcome {
        assert!(step.0 > 0, "Runner::run_to_end needs a positive step");
        loop {
            self.clock.advance(step);
            let now = self.clock.now();
            self.script.poll(now, &mut self.sources);
            if self.sources.gate().is_tripped() {
                self.logic.abort(AbortCause::FocusLoss);
            } else if let Err(e) = self.audio.step(now, false, &mut self.sounds) {
                // Buffer events that fell between the previous step and this
                // one came before this step's logic, so they must not see the
                // commands it emits.
                return self.output_failed(e);
            }
            let advance = self.logic.advance_to(now);
            self.stream.extend_from_slice(self.logic.events());
            if let Some(cause) = advance.aborted {
                self.audio.cancel(&mut self.sounds);
                self.render_step();
                return RunOutcome::Aborted(cause);
            }
            if let Err(e) = self.audio.step(now, true, &mut self.sounds) {
                return self.output_failed(e);
            }
            self.render_step();
            if advance.complete {
                return self.finish_handoff();
            }
        }
    }

    fn output_failed(&mut self, e: OutputError) -> RunOutcome {
        self.audio.cancel(&mut self.sounds);
        RunOutcome::OutputFailed(e)
    }

    fn finish_handoff(&mut self) -> RunOutcome {
        let mut idle = 0;
        loop {
            let queued = self.sounds.len();
            let pending = self.audio.engine().mixer().pending();
            if queued == 0 && pending == 0 {
                return RunOutcome::Complete;
            }
            if idle >= HANDOFF_WAKES {
                self.audio.cancel(&mut self.sounds);
                return RunOutcome::HandoffStalled;
            }
            let at = self.audio.next_wake();
            if at > self.clock.now() {
                self.clock.set(at);
            }
            if let Err(e) = self.audio.wake(&mut self.sounds) {
                return self.output_failed(e);
            }
            let progressed =
                self.sounds.len() < queued || self.audio.engine().mixer().pending() < pending;
            idle = if progressed { 0 } else { idle + 1 };
        }
    }

    fn render_step(&mut self) {
        let effects = &mut self.effects;
        self.render.drain_effects(|ev| effects.push(*ev));
        let _ = self.render.view();
    }

    #[must_use]
    pub fn stream(&self) -> &[JudgeEvent] {
        &self.stream
    }

    #[must_use]
    pub fn effects(&self) -> &[JudgeEvent] {
        &self.effects
    }

    #[must_use]
    pub fn dropped_effects(&self) -> u64 {
        self.render.dropped()
    }

    pub fn view(&mut self) -> &PlayView {
        self.render.view()
    }

    #[must_use]
    pub fn record(&self) -> Record {
        self.logic.record()
    }

    #[must_use]
    pub fn incomplete(&self) -> Incomplete {
        Incomplete {
            overflow: self.logic.overflowed() || self.sources.overflowed(),
            source_limit: self.sources.source_limited(),
            suspend: false,
            input_failed: false,
        }
    }

    #[must_use]
    pub const fn logic(&self) -> &Logic<'a> {
        &self.logic
    }

    #[must_use]
    pub const fn audio(&self) -> &RunnerAudio<O> {
        &self.audio
    }

    #[must_use]
    pub fn dropped_sounds(&self) -> u64 {
        self.sounds.dropped()
    }

    #[must_use]
    pub fn queued_sounds(&self) -> usize {
        self.sounds.len()
    }
}
