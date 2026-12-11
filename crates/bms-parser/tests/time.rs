use std::time::Instant;

use bms_model::{
    BEAT, Chart, HeaderValue, JudgmentHeader, JudgmentHeaderName, Note, NoteKind, Position, TimeUs,
};
use bms_parser::{Limits, LoadError, LoadOptions, Loaded, Warning, WarningKind, load_bms};
use sha2::{Digest, Sha256};

fn load(text: &str) -> Result<Loaded, LoadError> {
    load_with(text, Limits::default())
}

fn load_with(text: &str, limits: Limits) -> Result<Loaded, LoadError> {
    let dir = tempfile::tempdir().unwrap();
    let opts = LoadOptions {
        limits,
        ..LoadOptions::default()
    };
    let mut loaded = load_bms(text.as_bytes(), dir.path(), &opts)?;
    loaded
        .warnings
        .retain(|w| w.kind != WarningKind::MissingSoundFile);
    Ok(loaded)
}

fn times(notes: &[Note]) -> Vec<i64> {
    notes.iter().map(|n| n.time.0).collect()
}

fn id(n: usize) -> String {
    const DIGITS: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    assert!((1..36 * 36).contains(&n));
    String::from_utf8(vec![DIGITS[n / 36], DIGITS[n % 36]]).unwrap()
}

fn fingerprint(chart: &Chart) -> Vec<i64> {
    let mut times = Vec::new();
    for lane in &chart.lanes {
        for note in lane {
            times.push(note.time.0);
            if let NoteKind::Long { end, .. } = note.kind {
                times.push(end.0);
            }
        }
        times.push(-1);
    }
    times.extend(chart.bgm.iter().map(|e| e.time.0));
    times.push(-1);
    times
}

fn digest(values: &[i64]) -> String {
    let mut h = Sha256::new();
    for v in values {
        h.update(v.to_le_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

const MIXED: &str = "\
#BPM 137.5
#BPM01 211.25
#BPM02 89.875
#STOP01 96
#STOP02 13.5
#WAV01 a.wav
#WAV02 b.wav
#00111:01020102
#00102:0.75
#00109:0001
#00203:B4
#00211:0000000201
#00208:000002
#00302:1.375
#00316:0102010201
#00309:02
#00408:01
#00451:01000002
#00401:0000000001
#00513:01
";

fn cycling() -> String {
    let mut text = String::from(
        "#BPM 147.123456\n#BPM01 333.333333\n#BPM02 98.765432\n#BPM03 222.222\n\
         #STOP01 7.654321\n#STOP02 0.000003\n#WAV01 a.wav\n",
    );
    let sevenths = "01".repeat(7);
    let ninths = "0100".repeat(9);
    let elevenths = "000001".repeat(11);
    for m in 0..60 {
        let bpm = ["01", "02", "03"][m % 3];
        text.push_str(&format!("#{m:03}08:00{bpm}00\n"));
        text.push_str(&format!("#{m:03}11:{sevenths}\n"));
        text.push_str(&format!("#{m:03}14:{ninths}\n"));
        text.push_str(&format!("#{m:03}19:{elevenths}\n"));
        if m % 4 == 1 {
            text.push_str(&format!("#{m:03}09:0001000200\n"));
        }
        if m % 5 == 2 {
            text.push_str(&format!("#{m:03}02:0.{:06}\n", 123_457 + m * 1_013));
        }
    }
    text
}

fn projection(result: &Result<Loaded, LoadError>) -> String {
    use std::fmt::Write;
    let loaded = match result {
        Ok(loaded) => loaded,
        Err(e) => return format!("error {e:?}\n"),
    };
    let chart = &loaded.chart;
    let mut out = String::from("ok\n");
    for (l, lane) in chart.lanes.iter().enumerate() {
        write!(out, "lane {l}:").unwrap();
        for note in lane {
            write!(out, " {} {:?}", note.time.0, note.sound).unwrap();
            match note.kind {
                NoteKind::Tap => write!(out, " tap"),
                NoteKind::Long { end, end_sound, .. } => {
                    write!(out, " long {} {end_sound:?}", end.0)
                }
                NoteKind::Mine { damage } => write!(out, " mine {damage}"),
            }
            .unwrap();
        }
        out.push('\n');
    }
    for e in &chart.bgm {
        writeln!(out, "bgm {} {}", e.time.0, e.sound.0).unwrap();
    }
    for s in &chart.sounds {
        writeln!(out, "sound {:?}", s.name).unwrap();
    }
    let meta = &chart.meta;
    writeln!(out, "meta {:?} {:?}", meta.judgment_headers, meta.ln_mode).unwrap();
    for w in &loaded.warnings {
        writeln!(out, "warning {w:?}").unwrap();
    }
    out
}

fn fixtures() -> Vec<(String, Vec<u8>)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/charts");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    let mut out: Vec<(String, Vec<u8>)> = files
        .into_iter()
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read(p).unwrap())
        })
        .collect();
    for (name, text) in [
        ("mixed", MIXED.to_owned()),
        ("cycling", cycling()),
        ("primes", primes()),
        ("long decimals", LONG_DECIMALS.to_owned()),
        ("growing", growing(40, 3)),
    ] {
        out.push((name.to_owned(), text.into_bytes()));
    }
    out
}

#[test]
fn every_fixture_keeps_its_judgment_projection() {
    let got: Vec<(String, String)> = fixtures()
        .into_iter()
        .map(|(name, bytes)| {
            let dir = tempfile::tempdir().unwrap();
            let result = load_bms(&bytes, dir.path(), &LoadOptions::default());
            let digest = Sha256::digest(projection(&result).as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            (name, digest)
        })
        .collect();
    let expected = [
        (
            "bpm_stop.bms",
            "ee6328eab2c830033190644e067dc36cc1a8b9c121398614c9710e7ae6ea3632",
        ),
        (
            "case_variant.bms",
            "7a8d1dcac2532a7ca03d031a7ab5f2d34717dc8ea5ffe0a688eda29bb058a9a0",
        ),
        (
            "escape_drive.bms",
            "18fa27ca0ef8f057157b1b82f7065791caa20003f1fd503ada7245667e4d4cee",
        ),
        (
            "escape_fallback.bms",
            "474c0017b71fa3cf199a5ec2385588a14e945fbe53523d05198104910b76dce9",
        ),
        (
            "escape_junction.bms",
            "4330b954cf4a1a0b15ad30a02c4d98c704eae68ee75f0f85d806babba77f6408",
        ),
        (
            "escape_parent.bms",
            "18fa27ca0ef8f057157b1b82f7065791caa20003f1fd503ada7245667e4d4cee",
        ),
        (
            "escape_rooted.bms",
            "18fa27ca0ef8f057157b1b82f7065791caa20003f1fd503ada7245667e4d4cee",
        ),
        (
            "escape_unc.bms",
            "18fa27ca0ef8f057157b1b82f7065791caa20003f1fd503ada7245667e4d4cee",
        ),
        (
            "fallback.bms",
            "36787d686812e590e5a9312defef0ab923685a8a55e1bec2d947d8a63508bb80",
        ),
        (
            "judgment_headers.bms",
            "59b8d6a16efbb14bacf5579127865d3be7fe1ca3ad8b543b0e501727f271d66e",
        ),
        (
            "limits_measure.bms",
            "f33415d0511ba6dda75b2072409cda1a79a64695692d5264fafd7e6af1cd4a90",
        ),
        (
            "limits_tiny_bpm.bms",
            "25f1f9e92b83aadd436d8dd715163acd4169b48f8670787ff3d1943b98c06f6f",
        ),
        (
            "long_notes_lnobj.bms",
            "e2037b5591355e9089b47dc976871f437007a934605925a1e6f7608910da1225",
        ),
        (
            "long_notes_lntype1.bms",
            "e2037b5591355e9089b47dc976871f437007a934605925a1e6f7608910da1225",
        ),
        (
            "mines.bms",
            "71f58b2514980237db591576a39bd6bbda021e69d7d7f22829c7136f89992961",
        ),
        (
            "random_branches.bms",
            "635463b9aec927df48acc0f99d4b7a6915922da817aa139d6897ec4a0fa4a96b",
        ),
        (
            "random_nested.bms",
            "51fbd47ed5f8bc7ce0b483f108b1c6f7189fd5f0648fce6250f91d904998cd29",
        ),
        (
            "shift_jis_title.bms",
            "37d5ee612e38eeb02d3450070bbc1895370bc5c453cdcf9aa8b35a231e34e982",
        ),
        (
            "unsupported_lnmode.bms",
            "d4b4d2e7395e472a7f91f2d2c95c49c0aed87b882cc38d8a6d61d059bcd9ac6f",
        ),
        (
            "unsupported_lntype2.bms",
            "11b5c0c9d411711797adb3d95e07c231116fbb75ca6c9e3abd822f91ae28b7a1",
        ),
        (
            "unsupported_switch.bms",
            "fbb98aebd1cfa59e2ca89ba65df7fa3a74a9bfbed73ee9f0ccff7c4def5e9f6a",
        ),
        (
            "mixed",
            "60d84c6d8a24b347b902fc6ea147f1f5fc0963e8115cb2cce2a510cb594b7d27",
        ),
        (
            "cycling",
            "bd68b689f5e1f6a92283ddfa85564b06ef414226b9c23f84b96b5426762719c9",
        ),
        (
            "primes",
            "6c34e5a5a51c2b639174a813729f9579960d5dcad20648cd50e3f343d4815890",
        ),
        (
            "long decimals",
            "25d83c7a3e94afa9863ba4888eb2b1a6396999269c6f2707d3a697b09494af0c",
        ),
        (
            "growing",
            "4e5f0fe237a8bcd58bfbb363fe228b58704c73c3fabf69a3fa072da12a1cdca2",
        ),
    ];
    let got: Vec<(&str, &str)> = got.iter().map(|(n, d)| (n.as_str(), d.as_str())).collect();
    assert_eq!(got, expected);
}

#[test]
fn notes_closer_than_a_microsecond_all_stay() {
    let loaded = load(&growing(40, 3)).unwrap();
    assert_eq!(loaded.chart.lanes[1].len(), 1 + 3 * 959);
    assert!(
        loaded
            .warnings
            .iter()
            .all(|w| w.kind != WarningKind::SamePositionNoteDropped)
    );
}

#[test]
fn few_bpm_charts_keep_their_old_times() {
    let mixed = fingerprint(&load(MIXED).unwrap().chart);
    assert_eq!(
        mixed,
        vec![
            5706286, 6628400, 7362754, 8097107, 8831460, -1, 1745454, 2072727, 2400000, 3600000,
            4727272, 5172211, 9565813, 10417884, -1, -1, 10701908, -1, -1, -1, -1, -1, 10474689,
            -1
        ]
    );
    let cycling = fingerprint(&load(&cycling()).unwrap().chart);
    assert_eq!(cycling.len(), 1629);
    assert_eq!(
        digest(&cycling),
        "39aef5203823109c6c050ff3e9c43062a512e9c7f79b6e9798435abfcff44100"
    );
}

const PRIMES: [u32; 20] = [
    101, 103, 107, 109, 113, 127, 131, 137, 139, 149, 151, 157, 163, 167, 173, 179, 181, 191, 193,
    197,
];

fn primes() -> String {
    let mut text = String::from("#BPM 199\n#WAV01 a.wav\n");
    for (m, bpm) in PRIMES.iter().enumerate() {
        let id = id(m + 1);
        text.push_str(&format!("#BPM{id} {bpm}\n#{m:03}08:{id}\n#{m:03}11:0001\n"));
    }
    text.push_str("#02011:01\n");
    text
}

#[test]
fn many_distinct_bpms_keep_exact_time() {
    let loaded = load(&primes()).unwrap();
    assert_eq!(
        times(&loaded.chart.lanes[1]),
        vec![
            1_188_118, 3_541_286, 5_827_830, 8_050_242, 10_213_107, 12_219_935, 14_080_848,
            15_872_791, 17_612_013, 19_280_691, 20_880_762, 22_439_795, 23_940_323, 25_395_082,
            26_807_287, 28_171_319, 29_504_694, 30_795_949, 32_045_983, 33_276_882, 33_886_019
        ]
    );
}

const LONG_DECIMALS: &str = "\
#BPM 1.5E+02
#BPM02 98.7654321
#BPM03 1.00001E+07
#STOP01 4.16E-02
#WAV01 a.wav
#00011:0101
#00102:0.0078125
#00111:0101
#00208:02
#00209:01
#00211:010100
#00308:03
#00311:0101
#00411:01
";

#[test]
fn long_decimals_and_exponents_time_exactly() {
    let loaded = load(LONG_DECIMALS).unwrap();
    let chart = &loaded.chart;
    assert_eq!(
        times(&chart.lanes[1]),
        vec![
            0, 800_000, 1_600_000, 1_606_250, 1_612_500, 2_423_026, 4_043_026, 4_043_038, 4_043_050
        ]
    );
    assert_eq!(
        chart.bar_lines,
        [0, 128, 129, 257, 385].map(|n| Position(BEAT * n / 32))
    );
    assert_eq!(chart.scroll.initial_rate(), BEAT / 400_000);
    let pos = |t| chart.scroll.position_at(TimeUs(t));
    assert_eq!(pos(1_612_500), Position(BEAT * 129 / 32));
    assert_eq!(pos(1_612_500), pos(1_613_026));
    assert!(pos(1_613_027) > pos(1_613_026));
    assert_eq!(loaded.warnings, vec![]);
}

#[test]
fn digits_past_eighteen_are_cut_off_and_a_length_cut_to_zero_is_refused() {
    let text = "#BPM 150\n#00002:0.7654321098765432109876543210987654321098\n#00111:01\n";
    let loaded = load(text).unwrap();
    assert_eq!(times(&loaded.chart.lanes[1]), vec![1_224_691]);
    for (text, line) in [("#00102:1E-100\n", 1), ("#BPM 120\n#00302:0\n", 2)] {
        assert_eq!(
            load(text),
            Err(LoadError::InvalidValue {
                line,
                what: "measure length",
                reason: "the measure has no length, so its timing is undefined"
            }),
            "{text}"
        );
    }
}

#[test]
fn total_and_defexrank_take_the_decimal_grammar() {
    let meta = |header: &str| {
        let loaded = load(&format!("#BPM 120\n{header}\n#WAV01 a.wav\n#00111:01\n")).unwrap();
        (loaded.chart.meta, loaded.warnings)
    };
    let one = HeaderValue::ONE;
    let header = |name, value| vec![JudgmentHeader { name, value }];
    let (m, w) = meta("#TOTAL 312.3456789");
    assert_eq!(
        (m.judgment_headers, w),
        (
            header(
                JudgmentHeaderName::Total,
                HeaderValue::Decimal(312 * one + 345_678_900_000_000_000)
            ),
            vec![]
        )
    );
    let (m, w) = meta("#TOTAL 2.5E+02");
    assert_eq!(
        (m.judgment_headers, w),
        (
            header(JudgmentHeaderName::Total, HeaderValue::Decimal(250 * one)),
            vec![]
        )
    );
    let (m, w) = meta("#DEFEXRANK 1.0000005E+02");
    assert_eq!(
        (m.judgment_headers, w),
        (
            header(
                JudgmentHeaderName::DefExRank,
                HeaderValue::Decimal(100 * one + one / 20_000)
            ),
            vec![]
        )
    );
    for (text, name, what) in [
        ("#TOTAL 1e19", JudgmentHeaderName::Total, "#TOTAL"),
        (
            "#DEFEXRANK 7e13",
            JudgmentHeaderName::DefExRank,
            "#DEFEXRANK",
        ),
    ] {
        let (m, w) = meta(text);
        assert_eq!(
            m.judgment_headers,
            header(name, HeaderValue::NotANumber),
            "{text}"
        );
        assert_eq!(
            w,
            vec![Warning {
                line: Some(2),
                kind: WarningKind::NotANumber(what)
            }],
            "{text}"
        );
    }
}

#[test]
fn bpm_below_one_millionth_is_refused() {
    for (text, what) in [
        ("#BPM 0.0000009\n", "#BPM"),
        ("#BPM 120\n#BPM01 9E-07\n#00108:01\n", "#BPMxx"),
    ] {
        match load(text) {
            Err(LoadError::InvalidValue {
                what: w, reason, ..
            }) => assert_eq!((w, reason), (what, "below 0.000001"), "{text}"),
            other => panic!("{text}: {other:?}"),
        }
    }
    let loaded = load("#BPM 0.000001\n").unwrap();
    assert_eq!(
        loaded.chart.scroll.initial_rate(),
        BEAT / 60_000_000_000_000
    );
}

fn growing(last: usize, notes: usize) -> String {
    let mut text = String::from("#BPM 77777777\n#WAV01 a.wav\n");
    for m in 0..=last {
        let id = id(m + 1);
        text.push_str(&format!(
            "#BPM{id} {}\n#{m:03}08:{id}\n",
            99_999_999 - 2 * m
        ));
    }
    text.push_str(&format!("#{last:03}11:01\n"));
    if notes > 0 {
        let line = "01".repeat(notes);
        for m in last + 1..=999 {
            text.push_str(&format!("#{m:03}11:{line}\n"));
        }
    }
    text
}

// Covers: T01
#[test]
fn time_size_cap_is_reached_at_the_computed_measure() {
    let loaded = load(&growing(808, 0)).unwrap();
    assert_eq!(times(&loaded.chart.lanes[1]), vec![1_939]);
    assert_eq!(
        load(&growing(809, 0)),
        Err(LoadError::TimeOverflow { measure: 809 })
    );
}

// Covers: T01
#[test]
fn a_stop_that_overflows_the_time_cap_is_refused() {
    let text = "#BPM 3\n#BPM01 7\n#STOP01 1\n#00009:01\n#00108:01\n#00109:01\n#00111:01\n";
    let with_bits = |max_time_bits| {
        load_with(
            text,
            Limits {
                max_time_bits,
                ..Limits::default()
            },
        )
    };
    assert!(with_bits(5).is_ok());
    assert_eq!(with_bits(4), Err(LoadError::TimeOverflow { measure: 1 }));
}

#[test]
#[ignore = "timing run of about 480,000 objects: cargo test --release -p bms-parser --test time -- --ignored --nocapture"]
fn time_size_cap_worst_case_load_time() {
    let text = growing(807, 2500);
    let start = Instant::now();
    let loaded = load(&text).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(loaded.chart.bar_lines.len(), 1000);
    assert_eq!(loaded.chart.lanes[1].len(), 1 + 192 * 2500);
    let lane = &loaded.chart.lanes[1];
    assert!(lane.windows(2).any(|w| w[0].time == w[1].time));
    println!("heavy load: {elapsed:?}, {} notes kept", lane.len());
}

#[test]
#[ignore = "timing run of about 480,000 objects: cargo test --release -p bms-parser --test time -- --ignored --nocapture"]
fn small_denominator_load_time() {
    let mut text = String::from("#BPM 99998385\n#WAV01 a.wav\n#80711:01\n");
    let line = "01".repeat(2500);
    for m in 808..=999 {
        text.push_str(&format!("#{m:03}11:{line}\n"));
    }
    let start = Instant::now();
    let loaded = load(&text).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(loaded.chart.bar_lines.len(), 1000);
    println!(
        "small denominator: {elapsed:?}, {} notes kept",
        loaded.chart.lanes[1].len()
    );
}

#[test]
#[ignore = "timing run of about 480,000 objects: cargo test --release -p bms-parser --test time -- --ignored --nocapture"]
fn anchor_heavy_load_time() {
    let mut text = growing(807, 0);
    text.push_str("#BPMZY 150\n#BPMZZ 151\n");
    let changes = "ZYZZ".repeat(625);
    let notes = "01".repeat(1250);
    for m in 808..=999 {
        text.push_str(&format!("#{m:03}08:{changes}\n#{m:03}11:{notes}\n"));
    }
    let start = Instant::now();
    let loaded = load(&text).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(loaded.chart.lanes[1].len(), 1 + 192 * 1250);
    let segments = loaded.chart.scroll.segments().len();
    assert!(segments > 192 * 1250, "{segments}");
    println!("anchor heavy: {elapsed:?}, {segments} segments");
}
