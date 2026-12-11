use bms_model::{BEAT, Note, NoteAnchors, NoteKind, Position, SoundId, TimeUs, TimelineId};
use bms_parser::{LoadOptions, Loaded, WarningKind, load_bms};

fn load(text: &str) -> Loaded {
    let dir = tempfile::tempdir().unwrap();
    let mut loaded = load_bms(text.as_bytes(), dir.path(), &LoadOptions::default()).unwrap();
    loaded
        .warnings
        .retain(|w| w.kind != WarningKind::MissingSoundFile);
    loaded
}

fn kinds(loaded: &Loaded) -> Vec<WarningKind> {
    loaded.warnings.iter().map(|w| w.kind.clone()).collect()
}

fn line(slots: usize, index: usize, id: &str) -> String {
    (0..slots)
        .map(|i| if i == index { id } else { "00" })
        .collect()
}

fn units(n: i128, d: i128) -> Position {
    Position(BEAT * n / d)
}

const HEAD: &str = "#BPM 120\n#WAV01 a.wav\n#WAV02 b.wav\n";

#[test]
fn taps_at_distinct_positions_in_one_microsecond_both_stay() {
    let text = format!(
        "{HEAD}#00002:0.000001\n#00011:{}\n#00011:{}\n",
        line(4, 1, "01"),
        line(8, 1, "02")
    );
    let loaded = load(&text);
    let tap = |pos, sound, row| Note {
        time: TimeUs(0),
        pos,
        sound: Some(SoundId(sound)),
        kind: NoteKind::Tap,
        anchors: NoteAnchors {
            head: TimelineId(row),
            end: TimelineId(row),
        },
    };
    assert_eq!(
        loaded.chart.lanes[1],
        [
            tap(units(4, 8_000_000), 1, 1),
            tap(units(4, 4_000_000), 0, 2)
        ]
    );
    assert_eq!(kinds(&loaded), []);
}

#[test]
fn positions_that_quantize_together_stay_distinct() {
    let a = line(4096, 1, "01");
    let b = line(4097, 1, "02");
    for (first, second) in [(&a, &b), (&b, &a)] {
        let text = format!("{HEAD}#00002:0.000000000000000001\n#00011:{first}\n#00011:{second}\n");
        let loaded = load(&text);
        let lane = &loaded.chart.lanes[1];
        let got: Vec<_> = lane.iter().map(|n| (n.time, n.pos, n.sound)).collect();
        assert_eq!(
            got,
            [
                (TimeUs(0), Position(1180), Some(SoundId(1))),
                (TimeUs(0), Position(1180), Some(SoundId(0))),
            ]
        );
        let heads: Vec<_> = lane.iter().map(|n| n.anchors).collect();
        let on = |row| NoteAnchors {
            head: TimelineId(row),
            end: TimelineId(row),
        };
        assert_eq!(heads, [on(1), on(2)]);
        let rows: Vec<_> = loaded
            .chart
            .timeline
            .points()
            .iter()
            .map(|p| (p.at, p.pos))
            .collect();
        assert_eq!(
            rows,
            [
                (TimeUs(0), Position(0)),
                (TimeUs(0), Position(1180)),
                (TimeUs(0), Position(1180)),
            ]
        );
        assert_eq!(loaded.chart.validate_presentation(), Ok(()));
        assert_eq!(kinds(&loaded), []);
    }
}

#[test]
fn long_notes_may_start_and_end_in_one_microsecond() {
    let text = format!(
        "{HEAD}#LNTYPE 1\n#LNOBJ ZZ\n#00002:0.000001\n#00051:{}\n#00012:{}\n#00012:{}\n",
        "01010000",
        line(4, 0, "01"),
        line(4, 1, "ZZ"),
    );
    let loaded = load(&text);
    for l in [1, 2] {
        let lane = &loaded.chart.lanes[l];
        assert_eq!(lane.len(), 1, "key {l}");
        assert_eq!(lane[0].time, TimeUs(0));
        assert_eq!(lane[0].pos, Position(0));
        assert!(matches!(
            lane[0].kind,
            NoteKind::Long { end: TimeUs(0), end_pos, .. } if end_pos == units(1, 1_000_000)
        ));
    }
    assert_eq!(kinds(&loaded), []);
}

#[test]
fn a_head_may_start_at_the_microsecond_the_previous_long_note_ends() {
    let text = format!(
        "{HEAD}#LNTYPE 1\n#00002:0.000001\n#00053:{}\n#00013:{}\n",
        "0101000000000000",
        line(8, 2, "02")
    );
    let loaded = load(&text);
    let lane = &loaded.chart.lanes[3];
    assert_eq!(lane.len(), 2);
    assert!(matches!(
        lane[0].kind,
        NoteKind::Long { end: TimeUs(0), .. }
    ));
    assert_eq!((lane[1].time, lane[1].kind), (TimeUs(0), NoteKind::Tap));
    assert_eq!(lane[1].pos, units(1, 1_000_000));
    assert_eq!(kinds(&loaded), []);
}

#[test]
fn a_mine_may_share_a_microsecond_with_a_tap() {
    let text = format!(
        "{HEAD}#00002:0.000001\n#00014:{}\n#000D4:{}\n",
        line(4, 0, "01"),
        line(4, 1, "0A")
    );
    let loaded = load(&text);
    let lane: Vec<_> = loaded.chart.lanes[4]
        .iter()
        .map(|n| (n.time, n.kind))
        .collect();
    assert_eq!(
        lane,
        [
            (TimeUs(0), NoteKind::Tap),
            (TimeUs(0), NoteKind::Mine { damage: 10 })
        ]
    );
    assert_eq!(kinds(&loaded), []);
}

#[test]
fn objects_at_one_position_still_conflict() {
    let text = format!(
        "{HEAD}#00011:{}\n#00011:{}\n",
        line(2, 1, "01"),
        line(4, 2, "02")
    );
    let loaded = load(&text);
    let lane = &loaded.chart.lanes[1];
    assert_eq!(lane.len(), 1);
    assert_eq!(lane[0].sound, Some(SoundId(1)));
    assert_eq!(kinds(&loaded), [WarningKind::SamePositionNoteDropped]);

    let text = format!("{HEAD}#STOP01 96\n#00109:01\n#00111:01\n#00111:02\n#00211:01\n",);
    let loaded = load(&text);
    let lane = &loaded.chart.lanes[1];
    assert_eq!(lane.len(), 2);
    assert_eq!(
        (lane[0].time, lane[0].sound),
        (TimeUs(2_000_000), Some(SoundId(1)))
    );
    assert_eq!(kinds(&loaded), [WarningKind::SamePositionNoteDropped]);
}

#[test]
fn notes_split_by_a_bar_line_only_position_stay_distinct() {
    let text = format!(
        "{HEAD}#00002:0.000000000001\n#00102:0.000000000001\n#00011:{}\n#00211:01\n",
        line(4, 3, "01")
    );
    let loaded = load(&text);
    let lane = &loaded.chart.lanes[1];
    assert_eq!(lane.len(), 2);
    assert_eq!((lane[0].time, lane[1].time), (TimeUs(0), TimeUs(0)));
    assert_eq!(loaded.chart.bar_lines.len(), 3);
    assert_eq!(kinds(&loaded), []);
}
