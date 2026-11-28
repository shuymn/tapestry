//! The play view's stopped fact (dev-tools): published once the play left
//! its playing phase, by a stop and by Closing alike, and false again for
//! each new READY candidate, so a view neither playing nor stopped is
//! READY's.
#![cfg(feature = "dev-tools")]

mod common;

use bms_model::{Chart, ChartBuilder, TimeUs};
use common::{MS, device, lane};
use eval::InputStart;
use game::{Logic, LogicConfig, RenderSide};
use input::{SourceReader, source_queue};

const CONFIG: LogicConfig = LogicConfig {
    inputs: 64,
    effects: 64,
};

fn chart() -> Chart {
    ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(5_000 * MS))
        .build()
        .unwrap()
}

/// The published view's playing and stopped facts.
fn published(side: &mut RenderSide) -> (bool, bool) {
    let v = side.view();
    (v.playing, v.stopped)
}

/// A stop and Closing each publish that the play stopped; the candidate a
/// rearm starts publishes that it has not, and a play's first view too.
#[test]
fn a_stop_publishes_stopped_until_a_new_candidate() {
    let chart = chart();
    let rule = rules::tapestry();
    let dev = device(&[0]);
    for closing in [false, true] {
        let (writer, reader) = source_queue(8);
        let (mut logic, mut side) = Logic::<SourceReader>::new(
            &chart,
            &rule,
            &dev,
            &InputStart::default(),
            vec![reader],
            CONFIG,
            Vec::new(),
        )
        .unwrap();
        assert_eq!(published(&mut side), (false, false), "the first view");
        for round in 0..2 {
            logic.set_playing(true);
            writer.publish(TimeUs(200 * MS));
            logic.advance_to(TimeUs(200 * MS));
            assert_eq!(published(&mut side), (true, false), "{closing} {round}");
            if closing {
                logic.enter_closing(TimeUs(250 * MS));
            } else {
                logic.stop_playing();
            }
            assert_eq!(published(&mut side), (false, true), "{closing} {round}");
            let readers = logic.lend_readers();
            logic.restore_readers(readers);
            logic.rearm(&InputStart::default(), TimeUs(10_000 * MS));
            assert_eq!(published(&mut side), (false, false), "{closing} {round}");
        }
    }
}
