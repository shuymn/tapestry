//! The render preparation's wait serves the adjustments (design.md "Play
//! Adjustments"): F2 pressed while the render thread holds the attempt's
//! staging unanswered, the answer withheld until the step is published, so
//! only the wait itself can publish it.

use super::{Installers, LEVEL_SKIN, at_level, begin, on_rig, pending_play, polled, until};
use crate::selection::tests::F2Side;

/// The render preparation's wait (`poll_screen`) serves the adjustments:
/// F2 pressed while the attempt's staging waits for its answer is
/// published before the preparation ends.
// Revert: `serve_adjustments` removed from `poll_screen`'s wait -> not
// published while the render thread prepares.
#[test]
fn an_adjustment_during_the_render_preparation_is_published_before_it_ends() {
    let (_p, skin) = pending_play(LEVEL_SKIN);
    let l = at_level(14);
    let chart = l.chart().clone();
    let screens = Installers::default();
    let (driver, mut f2) = F2Side::new();
    let (published, ended) = on_rig(&chart, &screens, true, |rig| {
        rig.pending = Some(skin);
        rig.adjust = Some(driver);
        screens.hold_next_staging(&rig.render);
        let mut handle = begin(rig, &l);
        let _watchdog = crate::tests::Watchdog::arm("a held render preparation");
        std::thread::scope(|s| {
            let side = s.spawn(|| {
                until("the attempt staged", || screens.staging().is_some());
                f2.press();
                let published = f2.published();
                screens.release_staged();
                published
            });
            let ended = polled(rig, &mut handle);
            (side.join().unwrap(), ended)
        })
    });
    assert!(published, "not published while the render thread prepared");
    assert_eq!(ended.unwrap(), game::Preparation::Ready);
}
