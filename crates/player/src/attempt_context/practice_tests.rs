use bms_model::TimeUs;
use eval::InputStart;
use game::{Logic, LogicConfig};
use render::FrameInput;
use skin_model::{FrameReadouts, LaneView, QuadBatch, Side, field};

use super::AttemptContext;
use super::finish_tests::{device, skin};
use crate::imports::facts::tests::loaded_session;

fn practice_best_valid(text: &str) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let (skin, uvs) = skin(dir.path());
    let (_chart_dir, mut loaded) = loaded_session(text, "beatoraja-style", false);
    let practice = game::Practice {
        start: TimeUs(0),
        end: TimeUs(4_000_000),
        lead_in: TimeUs(1_000_000),
        initial_gauges: loaded.preset().gauges.iter().map(|g| g.start).collect(),
        repeat: true,
    };
    loaded.set_practice(Some(practice)).unwrap();
    loaded.begin_play();
    let owned = AttemptContext::new(loaded.attempt(), Side::Left, 0, false);
    let ctx = owned.context();
    assert!(matches!(ctx.attempt, skin_model::Attempt::Section(_)));
    let dev = device();
    let (_writer, reader) = input::source_queue(8);
    let (_logic, mut side) = Logic::with_section(
        loaded.chart(),
        loaded.preset(),
        &dev,
        &InputStart::default(),
        None,
        vec![reader],
        LogicConfig {
            judge: eval::JudgeAssist::Off,
            ln_mode: bms_model::LnMode::Ln,
            inputs: 16,
            effects: 16,
        },
        Vec::new(),
    )
    .unwrap();
    let mut play = skin.prepare(loaded.chart(), &ctx).unwrap();
    let mut batch = QuadBatch::with_capacity(skin.quad_capacity(), skin.run_capacity());
    let view = side.acquire(16, |_| {});
    let f = FrameInput {
        app: skin_model::AppReadouts::LAUNCH,
        state_us: 0,
        screen_us: 0,
        now: TimeUs(0),
        display_offset: TimeUs(0),
        lanes: LaneView::NONE,
        readouts: FrameReadouts::UNAVAILABLE,
        view,
        effects: &[],
        gauge: 0,
        overlay: &[],
        target: [1_920, 1_080],
        turntable: 0,
    };
    skin.build(&mut play, &render::skin_frame(&f), &uvs, &mut batch)
        .unwrap();
    play.state().fields[usize::from(field::BEST_VALID)] != 0
}

#[test]
fn a_practice_round_hides_the_best_only_where_a_random_drew() {
    assert!(!practice_best_valid(
        "#RANDOM 2\n#IF 1\n#00211:01\n#ENDIF\n#ENDRANDOM\n"
    ));
    assert!(practice_best_valid(
        "#SETRANDOM 1\n#IF 1\n#00211:01\n#ENDIF\n#ENDRANDOM\n"
    ));
}
