use bms_model::{AssistOptions, NoteKind, RowIdentity, assist_applied};
use bms_parser::{LoadOptions, load_bms};

#[test]
fn constant_leaves_a_chart_without_scroll_changes_as_loaded() {
    let text = "#BPM 123\n#WAV01 a.wav\n#WAV02 b.wav\n#LNTYPE 1\n\
                #00011:0001000100000001\n#00111:01000002\n#00212:0102\n\
                #00151:00010100\n#00251:0001\n";
    let dir = tempfile::tempdir().unwrap();
    let chart = load_bms(text.as_bytes(), dir.path(), &LoadOptions::default())
        .unwrap()
        .chart;
    let rate = chart.scroll.initial_rate();
    let notes = || chart.lanes.iter().flatten();
    assert!(notes().any(|n| matches!(n.kind, NoteKind::Long { .. })));
    assert!(
        notes().any(|n| n.pos.0 != rate * i128::from(n.time.0)),
        "a row whose exact position differs from its floored time at the initial rate"
    );
    let constant = AssistOptions {
        constant: true,
        ..AssistOptions::NONE
    };
    assert!(!assist_applied(constant, &chart));

    let out = constant.apply(chart.clone()).unwrap();

    assert_eq!(
        RowIdentity::of(&out.timeline),
        RowIdentity::of(&chart.timeline)
    );
    for (a, b) in out.lanes.iter().flatten().zip(notes()) {
        assert_eq!(
            (a.time, a.pos, a.end(), a.end_pos(), a.anchors),
            (b.time, b.pos, b.end(), b.end_pos(), b.anchors)
        );
    }
    assert_eq!(out, chart);
}
