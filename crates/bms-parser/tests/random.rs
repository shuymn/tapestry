use std::fs;
use std::path::Path;

use bms_model::TimeUs;
use bms_parser::{LoadError, LoadOptions, Loaded, WarningKind, load_bms};
use tempfile::TempDir;

fn chart(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/charts")
        .join(name);
    String::from_utf8(fs::read(&path).unwrap()).unwrap()
}

fn load_seeded(text: &str, seed: u64) -> Result<Loaded, LoadError> {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("click.wav"), b"RIFF").unwrap();
    load_bms(
        text.as_bytes(),
        dir.path(),
        &LoadOptions {
            seed,
            ..LoadOptions::default()
        },
    )
}

fn load(text: &str) -> Result<Loaded, LoadError> {
    load_seeded(text, 0)
}

fn times(notes: &[bms_model::Note]) -> Vec<i64> {
    notes.iter().map(|n| n.time.0).collect()
}

fn keys(loaded: &Loaded) -> Vec<usize> {
    keys_of(&loaded.chart.lanes)
}

fn keys_of(lanes: &[Vec<bms_model::Note>; 8]) -> Vec<usize> {
    (0..8).filter(|&l| !lanes[l].is_empty()).collect()
}

#[test]
fn setrandom_selects_each_branch() {
    let text = chart("random_branches.bms");
    let mut hashes = Vec::new();
    for (value, key) in [(1, 2), (2, 3), (3, 4)] {
        let fixed = text.replace("#RANDOM 3", &format!("#SETRANDOM {value}"));
        let loaded = load(&fixed).unwrap();
        assert_eq!(keys(&loaded), vec![1, key], "#SETRANDOM {value}");
        assert_eq!(loaded.chart.lanes[key][0].time, TimeUs(2_000_000));
        assert_eq!(loaded.chart.identity.random_results, vec![value]);
        hashes.push(loaded.chart.identity.resolved_hash);
    }
    assert_ne!(hashes[0], hashes[1]);
    assert_ne!(hashes[1], hashes[2]);
    assert_ne!(hashes[0], hashes[2]);
}

#[test]
fn seeded_branches_match_reference_values() {
    let text = chart("random_branches.bms");
    for (seed, value) in [(0, 2), (1, 3), (42, 2)] {
        let loaded = load_seeded(&text, seed).unwrap();
        assert_eq!(
            loaded.chart.identity.random_results,
            vec![value],
            "seed {seed}"
        );
        assert_eq!(keys(&loaded), vec![1, value as usize + 1], "seed {seed}");
    }
}

// Source: SF-007
#[test]
fn nested_blocks_read_by_the_top_flag_only() {
    let text = chart("random_nested.bms");
    for (outer, inner, read) in [
        (1, 1, vec![1, 3]),
        (1, 2, vec![2, 4]),
        (2, 1, vec![1, 3]),
        (2, 2, vec![2, 4]),
    ] {
        let fixed = text
            .replacen("#RANDOM 2", &format!("#SETRANDOM {outer}"), 1)
            .replace("#RANDOM 2", &format!("#SETRANDOM {inner}"));
        let loaded = load(&fixed).unwrap();
        assert_eq!(keys(&loaded), read, "outer {outer}, inner {inner}");
        assert_eq!(
            loaded.chart.identity.random_results,
            vec![outer, inner, inner]
        );
        assert_eq!(loaded.warnings, vec![]);
    }
}

#[test]
fn branch_results_are_recorded_in_order() {
    let text = "#BPM 120\n#WAV01 click.wav\n\
                #RANDOM 5\n#IF 1\n#00111:01\n#ENDIF\n#ENDRANDOM\n\
                #RANDOM 5\n#IF 1\n#00112:01\n#ENDIF\n\
                #SETRANDOM 7\n#IF 3\n#RANDOM 9\n#ENDIF\n#ENDRANDOM\n\
                #RANDOM 7\n";
    let loaded = load_seeded(text, 1).unwrap();
    assert_eq!(loaded.chart.identity.random_results, vec![1, 5, 7, 4, 1]);
    assert_eq!(keys(&loaded), vec![1]);
    assert!(loaded.seeded);
}

#[test]
fn only_a_random_draws_from_the_seed() {
    let fixed = "#BPM 120\n#WAV01 click.wav\n#SETRANDOM 2\n#IF 2\n#00111:01\n#ENDIF\n#ENDRANDOM\n";
    for seed in [0, 1, 7] {
        let loaded = load_seeded(fixed, seed).unwrap();
        assert_eq!(loaded.chart.identity.random_results, vec![2]);
        assert!(!loaded.seeded, "seed {seed}");
    }
    let unread = "#BPM 120\n#WAV01 click.wav\n#SETRANDOM 2\n#IF 1\n#RANDOM 3\n#ENDIF\n#00111:01\n";
    assert!(load(unread).unwrap().seeded);
    assert!(
        !load("#BPM 120\n#WAV01 click.wav\n#00111:01\n")
            .unwrap()
            .seeded
    );
}

#[test]
fn deep_blocks_are_bounded_only_by_the_line_limit() {
    let mut text = String::from("#BPM 120\n#WAV01 click.wav\n");
    for _ in 0..100 {
        text.push_str("#SETRANDOM 1\n#IF 1\n");
    }
    text.push_str("#00111:01\n");
    let loaded = load(&text).unwrap();
    assert_eq!(loaded.chart.identity.random_results.len(), 100);
    assert_eq!(keys(&loaded), vec![1]);
}

#[test]
fn headers_apply_only_in_the_branch_taken() {
    let text = "#BPM 120\n#WAV01 click.wav\n\
                #RANDOM 2\n\
                #IF 1\n#BPM01 240\n#LNOBJ ZZ\n#WAV02 other.wav\n#ENDIF\n\
                #IF 2\n#BPM01 60\n#ENDIF\n\
                #ENDRANDOM\n\
                #00108:01\n#00111:01ZZ\n#00211:02\n";
    for value in [1, 2] {
        let fixed = text.replace("#RANDOM 2", &format!("#SETRANDOM {value}"));
        let loaded = load(&fixed).unwrap();
        let lane = &loaded.chart.lanes[1];
        if value == 1 {
            assert_eq!(loaded.chart.sounds.len(), 2);
            assert_eq!(lane.len(), 2);
            assert!(matches!(
                lane[0].kind,
                bms_model::NoteKind::Long { end, .. } if end == TimeUs(2_500_000)
            ));
            assert_eq!(lane[1].time, TimeUs(3_000_000));
        } else {
            assert_eq!(loaded.chart.sounds.len(), 1);
            assert_eq!(lane.len(), 3);
            assert_eq!(lane[1].time, TimeUs(4_000_000));
            assert_eq!(lane[2].time, TimeUs(6_000_000));
        }
    }
}

// Source: SF-007
#[test]
fn stray_directives_warn_and_bad_values_fail() {
    let warned = |text: &str| {
        let loaded = load(text).unwrap();
        (
            keys(&loaded),
            loaded
                .warnings
                .into_iter()
                .map(|w| w.kind)
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        warned(
            "#BPM 120\n#WAV01 click.wav\n#IF 1\n#00111:01\n#ELSE\n#00112:01\n#ENDIF\n#IF 2\n#00113:01\n"
        ),
        (
            vec![1, 2, 3],
            vec![
                WarningKind::UnmatchedDirective("#IF"),
                WarningKind::UnmatchedDirective("#ELSE"),
                WarningKind::UnmatchedDirective("#ENDIF"),
            ]
        )
    );
    assert_eq!(
        warned(
            "#BPM 120\n#WAV01 click.wav\n#SETRANDOM 1\n#IF 2\n#ENDRANDOM\n#IF 1\n#00111:01\n#ENDIF\n#00112:01\n"
        ),
        (vec![2], vec![WarningKind::UnmatchedDirective("#IF")])
    );
    assert_eq!(
        warned("#BPM 120\n#WAV01 click.wav\n#ENDIF\n#ELSE\n#ENDRANDOM\n#00111:01\n"),
        (
            vec![1],
            vec![
                WarningKind::UnmatchedDirective("#ENDIF"),
                WarningKind::UnmatchedDirective("#ELSE"),
                WarningKind::UnmatchedDirective("#ENDRANDOM"),
            ]
        )
    );
    assert_eq!(
        warned("#BPM 120\n#WAV01 click.wav\n#00111:01\n#SETRANDOM 1\n#IF 1\n#00112:01\n"),
        (vec![1, 2], vec![WarningKind::UnclosedIf])
    );
    let mut sequential = String::from("#BPM 120\n#WAV01 click.wav\n#00111:01\n");
    for _ in 0..40 {
        sequential.push_str("#RANDOM 2\n#IF 1\n#ENDIF\n");
    }
    assert_eq!(
        load(&sequential)
            .unwrap()
            .chart
            .identity
            .random_results
            .len(),
        40
    );
    for bad in [
        "#RANDOM 0",
        "#RANDOM -1",
        "#RANDOM x",
        "#RANDOM 2147483648",
        "#SETRANDOM 0",
        "#IF 0",
        "#IF x",
    ] {
        let text = format!("#BPM 120\n{bad}\n#00111:01\n");
        assert!(
            matches!(load(&text), Err(LoadError::InvalidValue { line: 2, .. })),
            "{bad}"
        );
    }
}

#[test]
fn a_random_inside_a_branch_not_read_still_draws_and_tests() {
    for (outer, keys_read, results) in [(1, vec![1], vec![1, 1]), (2, vec![1, 2], vec![2, 1])] {
        let text = format!(
            "#BPM 120\n#WAV01 click.wav\n#SETRANDOM {outer}\n#IF 1\n#RANDOM 1\n#IF 1\n\
             #00111:01\n#ENDIF\n#ELSE\n#00112:01\n#ENDIF\n"
        );
        let loaded = load(&text).unwrap();
        assert_eq!(keys(&loaded), keys_read, "outer {outer}");
        assert_eq!(
            loaded.chart.identity.random_results, results,
            "outer {outer}"
        );
        assert_eq!(loaded.warnings, vec![], "outer {outer}");
    }
}

#[test]
fn elseif_is_rejected_whether_or_not_its_branch_is_reached() {
    for value in [1, 2] {
        let text = format!(
            "#BPM 120\n#WAV01 click.wav\n#SETRANDOM {value}\n#IF 1\n#00111:01\n\
             #ELSEIF 2\n#00112:01\n#ENDIF\n"
        );
        assert_eq!(
            load(&text),
            Err(LoadError::Unsupported {
                line: 6,
                what: "#ELSEIF".to_owned()
            }),
            "value {value}"
        );
    }
}

#[test]
fn branch_records_do_not_change_the_resolved_hash() {
    let text = "#BPM 120\n#WAV01 click.wav\n#00111:01\n#RANDOM 3\n";
    let a = load_seeded(text, 0).unwrap().chart.identity;
    let b = load_seeded(text, 1).unwrap().chart.identity;
    assert_eq!(a.random_results, vec![2]);
    assert_eq!(b.random_results, vec![3]);
    assert_eq!(a.resolved_hash, b.resolved_hash);
}

// Source: SF-007
#[test]
fn if_flags_stack_as_charts_expect() {
    let warned = |text: &str| {
        let loaded = load(text).unwrap();
        let warnings: Vec<_> = loaded
            .warnings
            .into_iter()
            .map(|w| (w.line, w.kind))
            .collect();
        (keys_of(&loaded.chart.lanes), warnings)
    };
    let text = "#BPM 120\n#WAV01 click.wav\n#SETRANDOM 2\n#IF 1\n#IF 2\n#00112:01\n#ENDIF\n#00113:01\n#ENDIF\n#00111:01\n";
    assert_eq!(
        warned(text),
        (vec![1, 2], vec![(Some(5), WarningKind::UnclosedIf)])
    );
    let two =
        "#BPM 120\n#WAV01 click.wav\n#RANDOM 1\n#IF 1\n#ENDRANDOM\n#RANDOM 1\n#IF 1\n#00111:01\n";
    assert_eq!(
        warned(two),
        (vec![1], vec![(None, WarningKind::UnclosedIf)])
    );
    let nested = "#BPM 120\n#WAV01 click.wav\n#SETRANDOM 2\n#IF 1\n#SETRANDOM 3\n#IF 3\n#00112:01\n#ENDIF\n#ENDRANDOM\n#00113:01\n#ENDIF\n#00111:01\n";
    assert_eq!(warned(nested).0, vec![1, 2]);
    let mut blocks = String::from("#BPM 120\n#WAV01 click.wav\n");
    let mut expected = Vec::new();
    for b in 1..=30_usize {
        let value = (b * 7) % 45 + 1;
        blocks.push_str(&format!("#SETRANDOM {value}\n"));
        for k in 1..=45 {
            let slots: String = (1..=45).map(|s| if s == k { "01" } else { "00" }).collect();
            blocks.push_str(&format!("#IF {k}\n#{b:03}11:{slots}\n"));
        }
        blocks.push_str("#ENDIF\n");
        let n = |x: usize| i64::try_from(x).unwrap();
        expected.push(2_000_000 * n(b) + 2_000_000 * n(value - 1) / 45);
    }
    blocks.push_str("#03111:01\n");
    let loaded = load(&blocks).unwrap();
    assert_eq!(times(&loaded.chart.lanes[1]), expected);
    let warnings: Vec<_> = loaded
        .warnings
        .into_iter()
        .map(|w| (w.line, w.kind))
        .collect();
    assert_eq!(
        warnings,
        vec![
            (Some(6), WarningKind::UnclosedIf),
            (None, WarningKind::UnclosedIf)
        ]
    );
}

#[test]
fn declared_sounds_cover_every_branch_taken_or_not() {
    let text = "\
#WAV01 top.wav
#wav02  lower.ogg  
#WAV03
#RANDOM 2
#IF 1
#WAV04 one.wav
#RANDOM 3
#IF 3
#WAV05 nested.wav
#ENDIF
#ENDRANDOM
#ELSE
#WAV04 else.wav
#ENDIF
#IF 2
#WAV06 two.wav
#WAV07 top.wav
#ENDIF
#ENDRANDOM
#00101:01
#BMP01 image.bmp
#WAVX x.wav
";
    let names =
        bms_parser::declared_sounds(text.as_bytes(), &bms_parser::Limits::default()).unwrap();
    assert_eq!(
        names.iter().map(String::as_str).collect::<Vec<_>>(),
        [
            "else.wav",
            "lower.ogg",
            "nested.wav",
            "one.wav",
            "top.wav",
            "two.wav"
        ]
    );
    for seed in 0..8 {
        for sound in load_seeded(text, seed).unwrap().chart.sounds {
            assert!(
                sound.name.is_empty() || names.contains(&sound.name),
                "{sound:?}"
            );
        }
    }
}

#[test]
fn declared_sounds_keep_the_loader_s_bounds() {
    let limits = bms_parser::Limits {
        max_lines: 2,
        ..bms_parser::Limits::default()
    };
    assert_eq!(
        bms_parser::declared_sounds(b"#WAV01 a.wav\n#WAV02 b.wav\n#WAV03 c.wav\n", &limits),
        Err(LoadError::TooManyLines { line: 3 })
    );
    let limits = bms_parser::Limits {
        max_file_bytes: 4,
        ..bms_parser::Limits::default()
    };
    assert_eq!(
        bms_parser::declared_sounds(b"#WAV01 a.wav", &limits),
        Err(LoadError::FileTooLarge { bytes: 12 })
    );
}
