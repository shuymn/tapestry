use std::fs;
use std::path::{Path, PathBuf};

use bms_model::{
    BEAT, HeaderValue, JudgmentHeader, JudgmentHeaderName, LnMode, Note, NoteAnchors, NoteKind,
    Position, SoundId, TimeUs, TimelineId,
};
use bms_parser::{LOADER_VERSION, Limits, LoadError, LoadOptions, Loaded, WarningKind, load_bms};
use tempfile::TempDir;

fn chart(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/charts")
        .join(name);
    fs::read(&path).unwrap()
}

fn write_wav(path: &Path) {
    const RATE: u32 = 8_000;
    let samples: Vec<i16> = (0..400)
        .map(|i| if i % 20 < 10 { 8_000 } else { -8_000 })
        .collect();
    let data_len = u32::try_from(samples.len() * 2).unwrap();
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&RATE.to_le_bytes());
    bytes.extend_from_slice(&(RATE * 2).to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, bytes).unwrap();
}

fn folder(sounds: &[&str]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in sounds {
        write_wav(&dir.path().join(name));
    }
    dir
}

fn load_in(bytes: &[u8], dir: &Path) -> Result<Loaded, LoadError> {
    load_bms(bytes, dir, &LoadOptions::default())
}

fn load_text(text: &str) -> Result<Loaded, LoadError> {
    let dir = folder(&["click.wav"]);
    load_in(text.as_bytes(), dir.path())
}

fn times(notes: &[Note]) -> Vec<i64> {
    notes.iter().map(|n| n.time.0).collect()
}

fn beats(beats: i128) -> Position {
    Position(beats * BEAT)
}

#[test]
fn bpm_change_and_stop_at_one_position_use_new_bpm() {
    let dir = folder(&["click.wav"]);
    let loaded = load_in(&chart("bpm_stop.bms"), dir.path()).unwrap();
    let chart = &loaded.chart;
    assert_eq!(
        times(&chart.lanes[1]),
        vec![2_000_000, 3_000_000, 4_082_409, 4_581_024]
    );
    assert_eq!(chart.bgm.len(), 1);
    assert_eq!(chart.bgm[0].time, TimeUs(4_581_024));
    assert_eq!(chart.bar_lines, [0, 4, 8, 11].map(beats));
    let positions: Vec<_> = chart.lanes[1].iter().map(|n| n.pos).collect();
    assert_eq!(positions, [4, 6, 10, 11].map(beats));
    let pos = |t| chart.scroll.position_at(TimeUs(t));
    assert_eq!(pos(2_000_000), beats(4));
    assert_eq!(pos(2_500_000), beats(4));
    assert!(pos(2_500_001) > pos(2_500_000));
    assert!(pos(4_082_409) < beats(10));
    assert_eq!(pos(4_082_410), beats(10));
    assert_eq!(pos(4_248_614), beats(10));
    assert!(pos(4_248_615) > beats(10));
    assert_eq!(chart.meta.title, "BPM and STOP");
    assert_eq!(
        chart.meta.judgment_headers,
        [
            JudgmentHeader {
                name: JudgmentHeaderName::Rank,
                value: HeaderValue::integer(2),
            },
            JudgmentHeader {
                name: JudgmentHeaderName::Total,
                value: HeaderValue::decimal_milli(250_500),
            },
        ]
    );
    assert_eq!(chart.identity.loader_version, LOADER_VERSION);
    assert_eq!(loaded.warnings, vec![]);
}

#[test]
fn rational_time_does_not_drift() {
    let mut text = String::from("#BPM 333.333\n#BPM01 333.333\n#WAV01 click.wav\n");
    for m in 0..=999 {
        text.push_str(&format!("#{m:03}08:01\n"));
    }
    text.push_str("#99911:01\n");
    let loaded = load_text(&text).unwrap();
    assert_eq!(times(&loaded.chart.lanes[1]), vec![719_280_719]);
    assert_eq!(loaded.chart.bar_lines.len(), 1000);
}

#[test]
fn lnobj_and_lntype1_build_the_same_spans() {
    let long = |start: i64, end: i64| Note {
        time: TimeUs(start),
        pos: beats(i128::from(start / 500_000)),
        sound: Some(SoundId(0)),
        kind: NoteKind::Long {
            end: TimeUs(end),
            end_pos: beats(i128::from(end / 500_000)),
            end_sound: None,
        },
        anchors: NoteAnchors::default(),
    };
    let mut expected: [Vec<Note>; 8] = Default::default();
    expected[1] = vec![long(2_000_000, 3_000_000)];
    expected[2] = vec![long(2_500_000, 4_000_000)];
    expected[0] = vec![long(2_000_000, 3_500_000)];
    expected[7] = vec![long(5_000_000, 6_000_000)];
    let dir = folder(&["click.wav"]);
    for name in ["long_notes_lnobj.bms", "long_notes_lntype1.bms"] {
        let loaded = load_in(&chart(name), dir.path()).unwrap();
        assert_eq!(loaded.chart.validate_presentation(), Ok(()), "{name}");
        let mut lanes = loaded.chart.lanes.clone();
        for note in lanes.iter_mut().flatten() {
            note.anchors = NoteAnchors::default();
        }
        assert_eq!(lanes, expected, "{name}");
        assert_eq!(
            loaded.chart.lanes.iter().map(Vec::len).sum::<usize>(),
            4,
            "{name}"
        );
        assert_eq!(loaded.warnings, vec![], "{name}");
    }
}

#[test]
fn shift_jis_title_decodes() {
    let dir = folder(&["click.wav"]);
    let loaded = load_in(&chart("shift_jis_title.bms"), dir.path()).unwrap();
    assert_eq!(
        loaded.chart.meta.title,
        "\u{67b6}\u{7a7a}\u{306e}\u{8a66}\u{9a13}\u{66f2} \u{ff5e}\u{591c}\u{660e}\u{3051}\u{ff5e}"
    );
    assert_eq!(loaded.warnings, vec![]);
}

#[test]
fn bpm_zero_is_rejected() {
    for (text, what) in [
        ("#BPM 0\n#00111:01\n", "#BPM"),
        ("#BPM 0.000000\n#00111:01\n", "#BPM"),
        ("#BPM -120\n#00111:01\n", "#BPM"),
        ("#BPM 120\n#BPM01 0\n#00108:01\n", "#BPMxx"),
    ] {
        match load_text(text) {
            Err(LoadError::InvalidValue { what: w, .. }) => assert_eq!(w, what, "{text}"),
            other => panic!("{text}: {other:?}"),
        }
    }
}

#[test]
fn bpm_keeps_eighteen_fractional_digits_and_cuts_the_rest() {
    let loaded = load_text("#BPM 120.000000000000000003\n#WAV01 click.wav\n#00111:01\n").unwrap();
    let rate = loaded.chart.scroll.initial_rate();
    assert_eq!(rate, BEAT / 500_000);
    assert_eq!(times(&loaded.chart.lanes[1]), vec![1_999_999]);
    let loaded = load_text("#BPM 120.0000000000000000007\n#WAV01 click.wav\n#00111:01\n").unwrap();
    assert_eq!(times(&loaded.chart.lanes[1]), vec![2_000_000]);
}

#[test]
fn oversized_measure_count_is_rejected() {
    let dir = folder(&["click.wav"]);
    assert_eq!(
        load_in(&chart("limits_measure.bms"), dir.path()),
        Err(LoadError::MeasureOutOfRange {
            line: 5,
            measure: 1000
        })
    );
    let opts = LoadOptions {
        limits: Limits {
            max_measure: 0,
            ..Limits::default()
        },
        ..LoadOptions::default()
    };
    assert_eq!(
        load_bms(&chart("bpm_stop.bms"), dir.path(), &opts),
        Err(LoadError::MeasureOutOfRange {
            line: 15,
            measure: 1
        })
    );
}

// Covers: T01
#[test]
fn text_limits_name_the_line() {
    let dir = folder(&["click.wav"]);
    let bytes = chart("bpm_stop.bms");
    let with = |limits: Limits| {
        load_bms(
            &bytes,
            dir.path(),
            &LoadOptions {
                limits,
                ..LoadOptions::default()
            },
        )
    };
    let base = Limits::default();
    assert_eq!(
        with(Limits {
            max_file_bytes: 10,
            ..base
        }),
        Err(LoadError::FileTooLarge { bytes: bytes.len() })
    );
    assert_eq!(
        with(Limits {
            max_lines: 3,
            ..base
        }),
        Err(LoadError::TooManyLines { line: 4 })
    );
    assert_eq!(
        with(Limits {
            max_objects: 3,
            ..base
        }),
        Err(LoadError::TooManyObjects { line: 17 })
    );
}

// Covers: T01
#[test]
fn tiny_bpm_exceeding_duration_cap_is_rejected() {
    let dir = folder(&["click.wav"]);
    assert_eq!(
        load_in(&chart("limits_tiny_bpm.bms"), dir.path()),
        Err(LoadError::DurationExceeded { measure: 1 })
    );
}

#[test]
fn chart_ending_exactly_at_duration_cap_loads() {
    let at_cap = "#BPM 60\n#WAV01 click.wav\n#90011:01\n";
    let loaded = load_text(at_cap).unwrap();
    assert_eq!(times(&loaded.chart.lanes[1]), vec![3_600_000_000]);
    let past = "#BPM 60\n#STOP01 1\n#WAV01 click.wav\n#90011:01\n#90009:01\n";
    assert_eq!(
        load_text(past),
        Err(LoadError::DurationExceeded { measure: 900 })
    );
}

// Covers: T01
#[test]
fn time_past_the_duration_cap_by_less_than_a_microsecond_is_refused() {
    let dir = folder(&["click.wav"]);
    let opts = LoadOptions {
        limits: Limits {
            max_duration: TimeUs(0),
            ..Limits::default()
        },
        ..LoadOptions::default()
    };
    let text = "#BPM 120\n#STOP01 0.000001\n#00009:01\n";
    assert_eq!(
        load_bms(text.as_bytes(), dir.path(), &opts),
        Err(LoadError::DurationExceeded { measure: 0 })
    );
    assert!(load_bms(b"#BPM 120\n", dir.path(), &opts).is_ok());
}

#[test]
fn lnmode_declares_ln_cn_and_hcn() {
    let mode = |header: &str| {
        load_text(&format!("#BPM 120\n{header}#00111:01\n")).map(|l| l.chart.meta.ln_mode)
    };
    assert_eq!(mode(""), Ok(None));
    assert_eq!(mode("#LNMODE 1\n"), Ok(Some(LnMode::Ln)));
    assert_eq!(mode("#LNMODE 2\n"), Ok(Some(LnMode::Cn)));
    assert_eq!(mode("#LNMODE 3\n"), Ok(Some(LnMode::Hcn)));
    for value in ["0", "4"] {
        assert_eq!(
            mode(&format!("#LNMODE {value}\n")),
            Err(LoadError::Unsupported {
                line: 2,
                what: format!("#LNMODE {value}"),
            })
        );
    }
}

#[test]
fn unsupported_lnmode_and_switch_are_errors() {
    let dir = folder(&["click.wav"]);
    for (name, line, what) in [
        ("unsupported_lnmode.bms", 3, "#LNMODE 4"),
        ("unsupported_switch.bms", 4, "#SWITCH"),
        ("unsupported_lntype2.bms", 3, "#LNTYPE 2"),
    ] {
        assert_eq!(
            load_in(&chart(name), dir.path()),
            Err(LoadError::Unsupported {
                line,
                what: what.to_owned()
            }),
            "{name}"
        );
    }
    assert_eq!(
        load_text("#BPM 120\n#00121:01\n"),
        Err(LoadError::Unsupported {
            line: 2,
            what: "2P lane channel 21".to_owned()
        })
    );
}

#[test]
fn sound_path_escape_is_rejected() {
    let outside = folder(&["x.wav"]);
    let dir = folder(&[]);
    for name in [
        "escape_parent.bms",
        "escape_drive.bms",
        "escape_rooted.bms",
        "escape_unc.bms",
    ] {
        assert_eq!(
            load_in(&chart(name), dir.path()),
            Err(LoadError::SoundPathRejected { line: 2 }),
            "{name}"
        );
    }
    link_dir(&dir.path().join("link"), outside.path());
    assert!(dir.path().join("link").join("x.wav").is_file());
    assert_eq!(
        load_in(&chart("escape_junction.bms"), dir.path()),
        Err(LoadError::SoundPathEscapes { line: 2 })
    );
    write_wav(&outside.path().join("a.ogg"));
    assert_eq!(
        load_in(&chart("escape_fallback.bms"), dir.path()),
        Err(LoadError::SoundPathEscapes { line: 2 })
    );
}

#[test]
fn case_variant_name_stays_in_folder() {
    let dir = folder(&[]);
    fs::create_dir(dir.path().join("sub")).unwrap();
    write_wav(&dir.path().join("sub").join("click.wav"));
    let loaded = load_in(&chart("case_variant.bms"), dir.path()).unwrap();
    let path = loaded.chart.sounds[0].path.clone();
    if cfg!(windows) {
        let path = path.unwrap();
        assert!(path.starts_with(dir.path().canonicalize().unwrap()));
        assert!(path.is_file());
    } else {
        assert_eq!(path, None);
    }
}

fn link_dir(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn extension_fallback_stays_in_folder() {
    let dir = folder(&["a.ogg"]);
    let loaded = load_in(&chart("fallback.bms"), dir.path()).unwrap();
    let expected: PathBuf = dir.path().canonicalize().unwrap().join("a.ogg");
    assert_eq!(loaded.chart.sounds.len(), 1);
    assert_eq!(loaded.chart.sounds[0].name, "a.wav");
    assert_eq!(
        loaded.chart.sounds[0].path.as_deref(),
        Some(expected.as_path())
    );
    assert_eq!(loaded.warnings, vec![]);

    let missing = folder(&[]);
    let loaded = load_in(&chart("fallback.bms"), missing.path()).unwrap();
    assert_eq!(loaded.chart.sounds[0].path, None);
    assert_eq!(loaded.warnings.len(), 1);
    assert_eq!(loaded.warnings[0].kind, WarningKind::MissingSoundFile);
}

#[test]
fn moving_chart_folder_keeps_resolved_hash() {
    let bytes = chart("bpm_stop.bms");
    let a = folder(&["click.wav"]);
    let b = folder(&["click.wav"]);
    let in_a = load_in(&bytes, a.path()).unwrap().chart;
    let in_b = load_in(&bytes, b.path()).unwrap().chart;
    assert_ne!(in_a.sounds[0].path, in_b.sounds[0].path);
    assert!(in_a.sounds[0].path.is_some());
    assert_ne!(in_a.identity.resolved_hash, [0; 32]);
    assert_eq!(in_a.identity.resolved_hash, in_b.identity.resolved_hash);
    let other = load_in(&chart("fallback.bms"), a.path()).unwrap().chart;
    assert_ne!(other.identity.resolved_hash, in_a.identity.resolved_hash);
}

#[test]
fn same_bytes_same_hashes() {
    const SHA256: &str = "313aa9d953946f8cf35af3900e20b598f3b866aa19517aedb409987d0e0b2fa3";
    const MD5: &str = "f3f28ed064ce1c019ba3b36322ac40ae";
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let dir = folder(&["click.wav"]);
    let bytes = chart("bpm_stop.bms");
    let first = load_in(&bytes, dir.path()).unwrap().chart.identity;
    let second = load_in(&bytes, dir.path()).unwrap().chart.identity;
    assert_eq!(hex(&first.sha256), SHA256);
    assert_eq!(hex(&first.md5), MD5);
    assert_eq!(first, second);
}

#[test]
fn mines_and_conflicts_follow_loader_rules() {
    let dir = folder(&["click.wav", "clack.wav"]);
    let loaded = load_in(&chart("mines.bms"), dir.path()).unwrap();
    let lanes = &loaded.chart.lanes;
    assert_eq!(lanes[1].len(), 2);
    assert_eq!(
        lanes[1][0].kind,
        NoteKind::Long {
            end: TimeUs(3_000_000),
            end_pos: beats(6),
            end_sound: None
        }
    );
    assert_eq!(lanes[1][1].time, TimeUs(4_000_000));
    assert_eq!(lanes[1][1].kind, NoteKind::Mine { damage: 10 });
    assert_eq!(lanes[2].len(), 1);
    assert!(matches!(lanes[2][0].kind, NoteKind::Long { .. }));
    assert_eq!(lanes[3].len(), 1);
    assert_eq!(lanes[3][0].sound, Some(SoundId(1)));
    assert_eq!(lanes[4].len(), 1);
    assert_eq!(lanes[4][0].kind, NoteKind::Tap);
    let kinds: Vec<_> = loaded.warnings.iter().map(|w| &w.kind).collect();
    let count = |k: &WarningKind| kinds.iter().filter(|&&w| w == k).count();
    assert_eq!(count(&WarningKind::NoteInsideLongNoteDropped), 2);
    assert_eq!(count(&WarningKind::SamePositionNoteDropped), 3);
    assert_eq!(kinds.len(), 5);
}

#[test]
fn empty_chart_loads_with_a_warning() {
    let loaded = load_text("#BPM 120\n#WAV01 click.wav\n#00101:01\n").unwrap();
    assert!(loaded.chart.lanes.iter().all(Vec::is_empty));
    assert_eq!(loaded.chart.bgm.len(), 1);
    assert_eq!(
        loaded.warnings.iter().map(|w| &w.kind).collect::<Vec<_>>(),
        vec![&WarningKind::NoPlayableNotes]
    );
}

#[test]
fn duplicated_lntype1_line_keeps_one_long_note() {
    let text = "#BPM 120\n#WAV01 click.wav\n#WAV02 click.wav\n#00151:0101\n#00151:0202\n";
    let loaded = load_text(text).unwrap();
    assert_eq!(
        loaded.chart.lanes[1],
        vec![Note {
            time: TimeUs(2_000_000),
            pos: beats(4),
            sound: Some(SoundId(1)),
            kind: NoteKind::Long {
                end: TimeUs(3_000_000),
                end_pos: beats(6),
                end_sound: None
            },
            anchors: NoteAnchors {
                head: TimelineId(1),
                end: TimelineId(2)
            }
        }]
    );
    assert_eq!(
        loaded.warnings.iter().map(|w| &w.kind).collect::<Vec<_>>(),
        vec![&WarningKind::SamePositionNoteDropped; 2]
    );
}

#[test]
fn notes_rounded_to_one_time_stay_in_position_order() {
    let text = "#BPM 120\n#WAV01 click.wav\n#WAV02 click.wav\n#00002:0.000001\n\
                #00011:00010000\n#00011:02\n";
    let loaded = load_text(text).unwrap();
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
        vec![tap(beats(0), 1, 0), tap(Position(BEAT / 1_000_000), 0, 1)]
    );
    assert_eq!(loaded.warnings, vec![]);
}

#[test]
fn long_note_edge_cases() {
    let text = "#BPM 120\n#LNOBJ ZZ\n#WAV01 click.wav\n#WAV02 click.wav\n\
                #00111:ZZ\n\
                #00152:01\n\
                #00153:0102\n\
                #00114:01\n#00214:ZZ\n#00154:00010001\n";
    let loaded = load_text(text).unwrap();
    let lanes = &loaded.chart.lanes;
    assert_eq!(lanes[1], vec![]);
    assert_eq!(lanes[2], vec![]);
    assert_eq!(
        lanes[3][0].kind,
        NoteKind::Long {
            end: TimeUs(3_000_000),
            end_pos: beats(6),
            end_sound: Some(SoundId(1))
        }
    );
    assert_eq!(times(&lanes[4]), vec![2_000_000]);
    assert_eq!(
        lanes[4][0].kind,
        NoteKind::Long {
            end: TimeUs(4_000_000),
            end_pos: beats(8),
            end_sound: None
        }
    );
    let warned: Vec<_> = loaded.warnings.iter().map(|w| (w.line, &w.kind)).collect();
    assert_eq!(
        warned,
        vec![
            (Some(5), &WarningKind::UnpairedLongNoteEnd),
            (Some(6), &WarningKind::UnpairedLongNoteStart),
            (Some(10), &WarningKind::NoteInsideLongNoteDropped),
        ]
    );
    let undefined = load_text("#BPM 120\n#00151:05\n#00251:05\n").unwrap();
    assert_eq!(
        undefined
            .warnings
            .iter()
            .map(|w| (w.line, &w.kind))
            .collect::<Vec<_>>(),
        vec![(Some(2), &WarningKind::UndefinedReference)]
    );
}

#[test]
fn resolved_hash_matches_golden() {
    const GOLDEN: &str = "ca323d6bcfa5bbd50c83057985781ff8ceb3cb4c760a042ac67cc05ebdff1850";
    let loaded = load_text("#BPM 120\n#WAV01 a.wav\n#00111:01\n").unwrap();
    let hex: String = loaded
        .chart
        .identity
        .resolved_hash
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect();
    assert_eq!(hex, GOLDEN);
}

#[test]
fn equal_times_on_other_beats_hash_differently() {
    let base = load_text("#BPM 7\n#WAV01 a.wav\n#00111:01\n#00211:01\n").unwrap();
    let moved = load_text(
        "#BPM 7.000000000007\n#WAV01 a.wav\n#00002:1.000000000001\n#00111:01\n#00211:01\n",
    )
    .unwrap();
    let (a, b) = (&base.chart.lanes[1], &moved.chart.lanes[1]);
    assert_eq!(times(a), times(b));
    assert_eq!(a[0].pos, beats(4));
    assert!(b[0].pos > a[0].pos);
    assert_ne!(
        base.chart.identity.resolved_hash,
        moved.chart.identity.resolved_hash
    );
}

#[test]
fn each_resolved_field_changes_the_resolved_hash() {
    const BASE: &[&str] = &[
        "#TITLE t",
        "#BPM 120",
        "#RANK 2",
        "#TOTAL 200",
        "#WAV01 a.wav",
        "#WAV02 b.wav",
        "#00111:01",
        "#00152:0101",
        "#00101:02",
        "#00211:01",
        "#00114:05",
        "#001D5:05",
        "#00412:01",
    ];
    type Variant<'a> = (&'a str, &'a [(usize, &'a str)], &'a [&'a str]);
    let variants: &[Variant<'_>] = &[
        ("base", &[], &[]),
        ("note time", &[(6, "#00111:0001")], &[]),
        ("note lane", &[(6, "#00113:01")], &[]),
        ("note sound", &[(6, "#00111:02")], &[]),
        ("silent tap to mine", &[(10, "#001D4:05")], &[]),
        ("mine damage", &[(11, "#001D5:06")], &[]),
        ("long-note end", &[(7, "#00152:01000001")], &[]),
        ("end sound", &[(7, "#00152:0102")], &[]),
        ("BGM time", &[(8, "#00101:0002")], &[]),
        ("BGM sound", &[(8, "#00101:01")], &[]),
        ("STOP", &[], &["#STOP01 48", "#00209:0001"]),
        ("BPM change", &[], &["#00203:00F0"]),
        ("bar line", &[], &["#00202:0.5", "#00302:1.5"]),
        (
            "same times, other beats",
            &[],
            &["#00103:F0", "#00102:2", "#00203:78"],
        ),
        ("title", &[(0, "#TITLE u")], &[]),
        ("rank", &[(2, "#RANK 3")], &[]),
        ("total", &[(3, "#TOTAL 201")], &[]),
        ("sound name", &[(5, "#WAV02 c.wav")], &[]),
    ];
    let mut seen: Vec<(&str, [u8; 32])> = Vec::new();
    for &(name, replace, add) in variants {
        let mut lines = BASE.to_vec();
        for &(i, line) in replace {
            lines[i] = line;
        }
        lines.extend_from_slice(add);
        let text = lines.join("\n") + "\n";
        let hash = load_text(&text).unwrap().chart.identity.resolved_hash;
        for (other, h) in &seen {
            assert_ne!(*h, hash, "{name} hashes like {other}");
        }
        seen.push((name, hash));
    }
    assert_eq!(seen.len(), 18);
}

#[test]
fn trailing_measures_after_the_last_object_are_dropped() {
    let text = "#BPM 60\n#WAV01 click.wav\n#00011:01\n#00211:0001\n#50003:0F\n#99902:0.5\n";
    let loaded = load_text(text).unwrap();
    assert_eq!(times(&loaded.chart.lanes[1]), vec![0, 10_000_000]);
    assert_eq!(loaded.chart.bar_lines, [0, 4, 8].map(beats));
    let pos = |t| loaded.chart.scroll.position_at(TimeUs(t));
    assert_eq!(
        pos(2_101_000_000).0 - pos(2_100_000_000).0,
        BEAT / 1_000_000 * 1_000_000
    );
    let bgm = "#BPM 60\n#WAV01 click.wav\n#00011:01\n#00401:01\n#99902:0.5\n";
    assert_eq!(load_text(bgm).unwrap().chart.bar_lines.len(), 5);
}

#[test]
fn negative_bpm_is_refused_as_reverse_scroll() {
    for (text, what) in [
        ("#BPM -150\n#00111:01\n", "#BPM"),
        ("#BPM 120\n#BPM01 -7.5\n#00108:01\n", "#BPMxx"),
    ] {
        match load_text(text) {
            Err(LoadError::InvalidValue {
                what: w, reason, ..
            }) => assert_eq!(
                (w, reason),
                (what, "negative BPM: reverse scroll is not supported yet"),
                "{text}"
            ),
            other => panic!("{text}: {other:?}"),
        }
    }
}

#[test]
fn empty_lnobj_and_lntype_without_a_type_are_skipped() {
    let long = |text: &str| {
        let loaded = load_text(text).unwrap();
        let ends: Vec<_> = loaded.chart.lanes[1]
            .iter()
            .map(|n| match n.kind {
                NoteKind::Long { end, .. } => (n.time.0, end.0),
                _ => (n.time.0, -1),
            })
            .collect();
        (ends, loaded.warnings)
    };
    let ignored = |what| {
        vec![bms_parser::Warning {
            line: Some(2),
            kind: WarningKind::IgnoredValue(what),
        }]
    };
    assert_eq!(
        long("#BPM 120\n#LNOBJ\n#WAV01 click.wav\n#LNOBJ \n#00111:0101\n"),
        (vec![(2_000_000, -1), (3_000_000, -1)], ignored("#LNOBJ"))
    );
    let pair = "#WAV01 click.wav\n#00151:0101\n";
    for (header, warnings) in [
        ("#LNTYPE 0", ignored("#LNTYPE")),
        ("#LNTYPE ZZ", ignored("#LNTYPE")),
        ("#LNTYPE 01", vec![]),
        ("#LNTYPE 00\n#LNTYPE ZZ", ignored("#LNTYPE")),
    ] {
        assert_eq!(
            long(&format!("#BPM 120\n{header}\n{pair}")),
            (vec![(2_000_000, 3_000_000)], warnings),
            "{header}"
        );
    }
    for value in ["3", "4294967296", "0004294967296"] {
        assert_eq!(
            load_text(&format!("#BPM 120\n#LNTYPE {value}\n#00111:01\n")),
            Err(LoadError::Unsupported {
                line: 2,
                what: format!("#LNTYPE {value}")
            }),
            "{value}"
        );
    }
}

#[test]
fn headers_and_channels_stage_1_does_not_use_are_silent() {
    let quiet = "#BPM 120\n#BASEBPM 150\n#CharFile c.chp\n#EXTCHR 01 02\n\
                 #maker someone\n#BGA01 01 0 0 8 8 0 0\n#Text0z hello\n#EXRANK01 50\n\
                 #WAV01 click.wav\n#00111:01\n#00131:01\n#00135:01\n#00139:01\n";
    let loaded = load_text(quiet).unwrap();
    assert_eq!(loaded.warnings, vec![]);
    assert_eq!(loaded.chart.lanes.iter().map(Vec::len).sum::<usize>(), 1);
    let loud = "#BPM 120\n#WAV01 click.wav\n#FOO 1\n#MIDIFILE m.mid\n#EXRANK 50\n\
                #BGA001 01 0 0 8 8 0 0\n#TEXT0! hi\n#00111:01\n#001A0:01\n#00117:01\n";
    assert_eq!(
        load_text(loud)
            .unwrap()
            .warnings
            .into_iter()
            .map(|w| w.kind)
            .collect::<Vec<_>>(),
        vec![
            WarningKind::UnknownHeader("FOO".to_owned()),
            WarningKind::UnknownHeader("MIDIFILE".to_owned()),
            WarningKind::UnknownHeader("EXRANK".to_owned()),
            WarningKind::UnknownHeader("BGA001".to_owned()),
            WarningKind::UnknownHeader("TEXT0!".to_owned()),
            WarningKind::IgnoredChannel("A0".to_owned()),
            WarningKind::IgnoredChannel("17".to_owned()),
        ]
    );
}
