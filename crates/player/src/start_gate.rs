//! The start gate's player side (design.md "Play Lifecycle", the start
//! gate): the real threads' part of the handshake the portable lifecycle
//! (`game::live`) drives through [`PlayerRig`](crate::play::PlayerRig).
//!
//! - **Input thread**: the adjustment tap goes to it once
//!   ([`PlayerGate::install`]); a gated opening asks it to open only where
//!   START and SELECT are verifiably released.
//! - **Audio thread**: the play starts with its transport held for the
//!   candidate's generation ([`game::TransportGate`]); a cancellation is
//!   acknowledged ([`game::AudioCounters::dropped`]) before the next
//!   attempt's candidate opens.
//!
//! Every run installs the gate with the adjustments' driver
//! (`install_adjustments` in `main.rs`).

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bms_model::TimeUs;
use game::AudioControl;
use input::{GatePhase, GateState, HoldLatch, StartGate};

use crate::input_side::InputLink;
use crate::render_side::{RenderLink, ScreenError};

/// How long a cancellation's acknowledgement is waited for: far beyond a
/// period, which is when the audio thread takes the cancel.
const DROP_TIMEOUT: Duration = game::SWITCH_TIMEOUT;

/// The start gate of the player's plays.
pub struct PlayerGate {
    gate: StartGate,
    latch: HoldLatch,
    /// The candidate armed last.
    armed: u32,
    /// The selection's loading lifetime is paused, not ended, until a
    /// candidate opens: a hold at the opening resumes it.
    loading: bool,
    /// A cancellation the audio thread never acknowledged: its output
    /// counts as failed, so no candidate opens after it. Shared with the
    /// rig's failure state ([`crate::failures::Failures`]).
    unacknowledged: Arc<AtomicBool>,
    /// How many times [`wait_dropped`] looked for the acknowledgement
    /// (tests).
    #[cfg(test)]
    drop_looks: u32,
}

impl PlayerGate {
    /// Sends the input thread `tap`, whose receiver the adjustments'
    /// driver reads, and keeps its start gate and hold latch.
    pub fn install(input: &InputLink, tap: input::AdjustmentTap) -> Self {
        let gate = tap.start_gate();
        let latch = tap.latch();
        input.tap(tap);
        Self {
            gate,
            latch,
            armed: 0,
            loading: false,
            unacknowledged: Arc::default(),
            #[cfg(test)]
            drop_looks: 0,
        }
    }

    /// Candidate `generation` opened.
    pub const fn opened(&mut self, generation: u32) {
        self.armed = generation;
    }

    /// Loading ends before an opening, the selection's loading lifetime
    /// still running when `loading`: it is paused rather than ended
    /// ([`RenderLink::pause_loading`]), so a hold at the opening returns
    /// to it ([`defer`](Self::defer)); paused already, it is paused again.
    ///
    /// # Errors
    ///
    /// As [`RenderLink::pause_loading`].
    pub fn end_loading(&mut self, render: &RenderLink, loading: bool) -> Result<(), ScreenError> {
        self.loading |= loading;
        if self.loading {
            render.pause_loading()
        } else {
            Ok(())
        }
    }

    /// The opening was deferred by a hold: a paused loading lifetime is
    /// drawn again, with its clock.
    pub fn defer(&self, render: &RenderLink) {
        if self.loading {
            render.resume_loading();
        }
    }

    /// A candidate opened: a paused loading lifetime ends.
    pub fn end_paused_loading(&mut self, render: &RenderLink) {
        if std::mem::take(&mut self.loading) {
            render.clear_loading();
        }
    }

    /// Whether START or SELECT is held, or may be, as the latch reads: when
    /// to ask the input side again.
    #[must_use]
    pub fn holding(&self) -> bool {
        let hold = self.latch.read();
        hold.held || hold.unverified
    }

    /// Whether a cancellation went unacknowledged by the audio thread
    /// ([`wait_dropped`]): the output's failure, which ends the attempt
    /// before another candidate opens.
    #[must_use]
    pub fn unacknowledged(&self) -> bool {
        self.unacknowledged.load(Ordering::Acquire)
    }

    /// The flag [`unacknowledged`](Self::unacknowledged) reads, shared.
    pub fn stall_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.unacknowledged)
    }

    /// The start gate now.
    #[must_use]
    pub fn state(&self) -> GateState {
        self.gate.state()
    }

    /// Cancels candidate `generation` unless it committed first: `true`
    /// when it committed.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn settle(&self, generation: u32) -> bool {
        let _ = self.gate.cancel();
        self.gate.state()
            == GateState {
                generation,
                phase: GatePhase::Committed,
            }
    }

    /// The transport authorization of the candidate armed last, committing
    /// at chart time `commit_at`.
    #[must_use]
    pub fn transport(&self, commit_at: TimeUs) -> game::TransportGate {
        game::TransportGate {
            gate: self.gate.clone(),
            generation: self.armed,
            commit_at,
        }
    }
}

/// Waits, at most [`DROP_TIMEOUT`], until the audio thread acknowledged
/// dropping candidate `generation`'s transport, or `gate` shows it
/// committed: no authorization of it is left when the next opens. A worker
/// that fails shows as the output's failure; one that does not answer in
/// time is marked so on the gate ([`PlayerGate::unacknowledged`]), and
/// counts as failed from then on.
pub fn wait_dropped(control: &AudioControl, gate: &mut PlayerGate, generation: u32) {
    // Latched: the output has failed already, and nothing more is waited.
    if gate.unacknowledged() {
        return;
    }
    let counters = control.counters();
    let begun = Instant::now();
    loop {
        #[cfg(test)]
        {
            gate.drop_looks = gate.drop_looks.saturating_add(1);
        }
        if counters.dropped(generation)
            || gate.state().phase == GatePhase::Committed
            || control.failure().is_some()
        {
            return;
        }
        if begun.elapsed() >= DROP_TIMEOUT {
            gate.unacknowledged.store(true, Ordering::Release);
            return;
        }
        std::thread::sleep(Duration::from_micros(200));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use audio::{AudioEngine, Gain, Sound, SoundBank};
    use bms_model::TimeUs;
    use eval::ControlId;
    use game::{audio_control, audio_link_at};
    use input::{AdjustmentBindings, QpcClock, TapControl, Waker};

    use super::{PlayerGate, wait_dropped};
    use crate::controls::Controls;
    use crate::input_side::{Hook, InputLink, Mode, link};

    /// A gate installed on an input link with START on Q, and the link's
    /// two ends.
    fn installed() -> (PlayerGate, Hook, InputLink) {
        let controls = Arc::new(Controls::new(QpcClock::start()));
        let (hook, input) = link(controls, Mode::Clock, Waker::new().unwrap());
        let (mut tap, _rx) = input::adjustment_queue(AdjustmentBindings {
            controls: vec![(TapControl::Key(ControlId(0x10)), 0)],
            latched: 1,
            ..AdjustmentBindings::default()
        })
        .unwrap();
        tap.set_active(true);
        let gate = PlayerGate::install(&input, tap);
        (gate, hook, input)
    }

    /// A cancellation the audio thread never acknowledges (a worker kept
    /// but never stepped): once the wait runs out the output counts as
    /// stalled, which ends the attempt before another candidate opens.
    #[test]
    fn an_unacknowledged_cancellation_fails_the_output() {
        let bank = Arc::new(SoundBank::from_sounds(
            48_000,
            vec![Sound::mono(vec![0; 480])],
        ));
        let engine = AudioEngine::with_schedule(bank, Vec::new(), 48_000, 480, 16, 0).unwrap();
        let (mut control, _worker) = audio_control(engine);
        let (mut gate, _hook, input) = installed();
        gate.gate.arm(1);
        gate.armed = 1;
        let (_sink, queue) = audio_link_at(4, TimeUs(0));
        control
            .play_gated(
                TimeUs(0),
                queue,
                Gain::HEADROOM,
                None,
                gate.transport(TimeUs(0)),
            )
            .unwrap();
        assert!(!gate.settle(1));
        control.cancel();
        // As the rig reads it.
        let mut failures = crate::failures::Failures::new(
            input.failure_handle(),
            control.failure_probe(),
            Arc::default(),
        );
        failures.install(game::InputFailureCell::default(), gate.stall_flag());
        assert_eq!(failures.output(), None);
        wait_dropped(&control, &mut gate, 1);
        assert_eq!(
            failures.output(),
            Some(audio::OutputError::Stalled),
            "the next candidate may open without the acknowledgement"
        );
        // The attempt's final settlement waits no more once latched: it
        // does not look for the acknowledgement again.
        let looks = gate.drop_looks;
        assert!(looks > 0);
        wait_dropped(&control, &mut gate, 1);
        assert_eq!(gate.drop_looks, looks, "waited again");
    }
}
