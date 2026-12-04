//! The load's job waits serve the adjustments (design.md "Play
//! Adjustments"): F2 pressed on a job's own thread while the game thread
//! waits for that job, the job held until the step is published, so only
//! the wait itself can publish it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bms_model::Speed;
use game::coord::Spawner;
use game::{AppRig as _, Loading};

use super::{Probe, analysis, bench, decodes_with, hook, loaded, on_rig, outcome, song};
use crate::render_side::tests::Installers;
use crate::selection::tests::F2Side;

/// A chart's load whose job at `at` presses F2 once, on its own thread,
/// and waits there until the step is published: whether it was, and how
/// the load ended. The rig's driver is the one F2 steps.
fn pressed_in(at: Probe) -> (bool, Loading) {
    let dir = tempfile::tempdir().unwrap();
    let path = song(dir.path(), "");
    let loaded = loaded(dir.path(), &path, Speed::NORMAL);
    let (driver, f2) = F2Side::new();
    let side = Mutex::new(Some(f2));
    let published = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&published);
    let decodes = decodes_with(hook(move |p, _, _| {
        if p == at
            && let Some(mut f2) = side.lock().unwrap().take()
        {
            f2.press();
            seen.store(f2.published(), Ordering::SeqCst);
        }
    }));
    let mut b = bench(dir.path(), decodes, Spawner::SYSTEM);
    let got = on_rig(
        b.sel.take().unwrap(),
        &Installers::default(),
        false,
        |rig| {
            rig.adjust = Some(driver);
            let got = outcome(rig.load_chart(&loaded, &mut game::Decision::off()));
            assert!(
                rig.adjust
                    .as_ref()
                    .is_some_and(|d| F2Side::stepped(&d.snapshot())),
                "the driver kept the step"
            );
            got
        },
    );
    assert!(analysis(&b.decodes).is_some(), "the chart was measured");
    (published.load(Ordering::SeqCst), got)
}

/// The decode's wait (the Bank job's) serves the adjustments: F2 pressed
/// while the bank decodes is published before the decode ends.
// Revert: `serve_adjustments` removed from `decode_bank`'s wait -> not
// published while the bank decodes.
#[test]
fn an_adjustment_during_the_decode_is_published_before_it_ends() {
    let (published, got) = pressed_in(Probe::Decode(Speed::NORMAL));
    assert!(published, "not published while the decode waited");
    assert_eq!(got, Loading::Ready);
}

/// The loudness measurement's wait (the Measure job's) serves the
/// adjustments: F2 pressed while the chart is measured is published before
/// the measurement ends.
// Revert: `serve_adjustments` removed from `measure_scoped`'s wait -> not
// published while the chart is measured.
#[test]
fn an_adjustment_during_the_measurement_is_published_before_it_ends() {
    let (published, got) = pressed_in(Probe::Analysis);
    assert!(published, "not published while the measurement waited");
    assert_eq!(got, Loading::Ready);
}
