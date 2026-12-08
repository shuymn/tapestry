#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, Ordering};

use rtrb::Consumer;

use crate::engine::{AudioEngine, SoundCmd};
use crate::output::{AudioOutput, OutputError};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunReport {
    pub steps: u64,
    pub frames: u64,
}

pub fn run_audio(
    output: &mut impl AudioOutput,
    engine: &mut AudioEngine,
    cmds: &mut Consumer<SoundCmd>,
    stop: &AtomicBool,
) -> Result<RunReport, OutputError> {
    let mut report = RunReport::default();
    while !stop.load(Ordering::Acquire) {
        let step = engine.step(output, cmds)?;
        report.steps += 1;
        report.frames += u64::from(step.frames);
    }
    Ok(report)
}
