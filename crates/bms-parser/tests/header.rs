//! `read_header` over self-made chart text.

use bms_parser::{Header, Labels, Limits, LoadError, LoadOptions, read_header};

#[test]
fn read_header_resolves_no_time_and_no_random() {
    // Every line the loader would refuse: a negative BPM, a measure of no
    // length, `#RANDOM 0` and `#SWITCH`. The header ignores them all and
    // keeps only what stands outside the `#IF` and `#SWITCH` blocks.
    let text = "\
#PLAYER 1
#TITLE Outer
#ARTIST Someone
#BPM -120
#00102:0
#00111:0101
#RANDOM 0
#IF 1
#TITLE Branch one
#GENRE Hidden
#ENDIF
#IF 2
#ARTIST Branch two
#ENDIF
#ENDRANDOM
#SWITCH 2
#CASE 1
#SUBTITLE Case
#ENDSW
#PLAYLEVEL 12
";
    let dir = tempfile::tempdir().unwrap();
    assert!(
        bms_parser::load_bms(text.as_bytes(), dir.path(), &LoadOptions::default()).is_err(),
        "the loader refuses the text"
    );
    let header = read_header(text.as_bytes(), &Limits::default()).unwrap();
    assert_eq!(
        header,
        Header {
            title: Some("Outer".to_owned()),
            artist: Some("Someone".to_owned()),
            playlevel: Some("12".to_owned()),
            bpm: Some("-120".to_owned()),
            ..Header::default()
        }
    );
}

#[test]
fn read_header_decodes_shift_jis_and_keeps_the_last_value() {
    let (bytes, _, unmappable) = encoding_rs::SHIFT_JIS
        .encode("#TITLE 最初\n#TITLE 曲名テスト\n#ARTIST 作者\n#SUBTITLE [ANOTHER]\n#BPM 150.5\n");
    assert!(!unmappable);
    let header = read_header(&bytes, &Limits::default()).unwrap();
    assert_eq!(header.title.as_deref(), Some("曲名テスト"));
    assert_eq!(header.artist.as_deref(), Some("作者"));
    assert_eq!(header.subtitle.as_deref(), Some("[ANOTHER]"));
    assert_eq!(header.bpm.as_deref(), Some("150.5"));
    assert_eq!(header.genre, None);
}

#[test]
fn read_header_takes_the_loaders_file_cap() {
    let limits = Limits {
        max_file_bytes: 8,
        ..Limits::default()
    };
    assert!(read_header(b"#TITLE a", &limits).is_ok());
    assert_eq!(
        read_header(b"#TITLE ab", &limits),
        Err(LoadError::FileTooLarge { bytes: 9 })
    );
}

/// The loader's labels come from the resolved chart: a taken `#IF`
/// branch's declarations count and an untaken one's do not, unlike
/// `read_header`, which skips every block; the last declaration wins,
/// its value trimmed of Unicode whitespace.
#[test]
fn the_loaders_labels_come_from_the_taken_branches() {
    let text = "\
#PLAYER 1
#TITLE Outer
#ARTIST Someone
#SUBTITLE First
#SUBTITLE [ANOTHER]
#PLAYLEVEL 12
#DIFFICULTY 2
#BPM 120
#SETRANDOM 2
#IF 1
#GENRE Untaken
#PLAYLEVEL 3
#DIFFICULTY 5
#BMP01 untaken.bmp
#ENDIF
#IF 2
#ARTIST Branch two
#SUBARTIST Two
#PLAYLEVEL \u{3000}9a \t
#DIFFICULTY 4
#ENDIF
#ENDRANDOM
#00111:01
";
    let dir = tempfile::tempdir().unwrap();
    let loaded =
        bms_parser::load_bms(text.as_bytes(), dir.path(), &LoadOptions::default()).unwrap();
    assert_eq!(loaded.chart.meta.title, "Outer");
    assert_eq!(
        loaded.labels,
        Labels {
            subtitle: "[ANOTHER]".to_owned(),
            artist: "Branch two".to_owned(),
            subartist: "Two".to_owned(),
            genre: String::new(),
            stagefile: String::new(),
            backbmp: String::new(),
            banner: String::new(),
            preview: String::new(),
            playlevel: "9a".to_owned(),
            difficulty: "4".to_owned(),
            bga: false,
        }
    );
    let header = read_header(text.as_bytes(), &Limits::default()).unwrap();
    assert_eq!(header.artist.as_deref(), Some("Someone"));
    assert_eq!(header.difficulty.as_deref(), Some("2"));
    let listing = bms_parser::read_listing(text.as_bytes(), &Limits::default()).unwrap();
    assert!(!listing.bga);
}

/// A `#DIFFICULTY` that does not read as an integer token keeps the one
/// before it, in the loader and the listing alike, fullwidth digits
/// included; one that reads replaces it, whatever its value, kept as its
/// trimmed text.
#[test]
fn an_unreadable_difficulty_keeps_the_one_before() {
    let chart = |defs: &str| format!("#PLAYER 1\n#TITLE t\n#BPM 120\n{defs}\n#00111:01\n");
    let read = |text: &str| {
        let dir = tempfile::tempdir().unwrap();
        let loaded =
            bms_parser::load_bms(text.as_bytes(), dir.path(), &LoadOptions::default()).unwrap();
        let header = read_header(text.as_bytes(), &Limits::default()).unwrap();
        (loaded.labels.difficulty, header.difficulty)
    };
    let some = |s: &str| (s.to_owned(), Some(s.to_owned()));
    for (defs, want) in [
        ("#DIFFICULTY 4\n#DIFFICULTY broken", some("4")),
        ("#DIFFICULTY 4\n#DIFFICULTY 9", some("9")),
        ("#DIFFICULTY 4\n#DIFFICULTY -1", some("-1")),
        ("#DIFFICULTY 4\n#DIFFICULTY 99999999999", some("4")),
        ("#DIFFICULTY broken", (String::new(), None)),
        ("#DIFFICULTY 4\n#DIFFICULTY \u{FF13}", some("4")),
        ("#DIFFICULTY \u{FF13}", (String::new(), None)),
        ("#DIFFICULTY 4\n#DIFFICULTY +3", some("+3")),
        ("#DIFFICULTY 4\n#difficulty \u{3000}2\u{3000}", some("2")),
    ] {
        assert_eq!(read(&chart(defs)), want, "{defs:?}");
    }
}

/// A header value reads as an integer when it is an integer token: one
/// optional `+` or `-`, then ASCII digits `0`-`9`, within `i32`. Anything
/// else, other scripts' digits and surrounding whitespace included, reads
/// none.
#[test]
fn a_header_integer_is_an_ascii_token() {
    use bms_parser::header_integer;
    for (text, want) in [
        ("12", 12),
        ("+12", 12),
        ("-1", -1),
        ("-0", 0),
        ("+0", 0),
        ("0000000000000000000012", 12),
        ("2147483647", i32::MAX),
        ("-2147483648", i32::MIN),
    ] {
        assert_eq!(header_integer(text), Some(want), "{text:?}");
    }
    for text in [
        "2147483648",
        "-2147483649",
        "99999999999999999999",
        "",
        "+",
        "-",
        "+-1",
        "--1",
        "\u{FF11}\u{FF12}",
        "+\u{FF13}",
        "\u{661}\u{662}",
        "1\u{662}",
        "\u{1D7CF}\u{1D7D0}",
        " 12",
        "12 ",
        "1 2",
        "12a",
        "1.5",
        "12.0",
        "1e1",
        "0x0C",
        "1_2",
        "NaN",
        "\u{216B}",
        "\u{BD}",
    ] {
        assert_eq!(header_integer(text), None, "{text:?}");
    }
}

/// A chart has a BGA when a `#BMPxx` definition naming a file stands in
/// what is read: the loader's taken branches, the listing's top level. It
/// is read as every header is: the name `BMP` and a two-character object
/// id, any case, then whitespace and the file name, trimmed. Whether a
/// channel shows it does not matter.
#[test]
fn a_bmp_definition_naming_a_file_is_a_bga() {
    let chart = |defs: &str| format!("#PLAYER 1\n#TITLE t\n#BPM 120\n{defs}\n#00111:01\n");
    let read = |text: &str| {
        let dir = tempfile::tempdir().unwrap();
        let loaded =
            bms_parser::load_bms(text.as_bytes(), dir.path(), &LoadOptions::default()).unwrap();
        let listing = bms_parser::read_listing(text.as_bytes(), &Limits::default()).unwrap();
        (loaded.labels.bga, listing.bga)
    };
    for (defs, want) in [
        ("#BMP00 poor.bmp", (true, true)),
        ("#bmpZZ  a.png ", (true, true)),
        ("#BMP01\ta.bmp", (true, true)),
        ("#BmP01 a", (true, true)),
        ("#BMP01", (false, false)),
        ("#BMP01 ", (false, false)),
        // No file name once the value is trimmed.
        ("#BMP01  ", (false, false)),
        ("#BMP01 \u{3000}", (false, false)),
        // Names other than `BMP` and a two-character id.
        ("#BmP01xa", (false, false)),
        ("#BMP01\u{1F600}", (false, false)),
        ("#BMP01\u{e9}", (false, false)),
        ("#BMP001 a.bmp", (false, false)),
        ("#BMP0! a.bmp", (false, false)),
        ("#BMP001", (false, false)),
        ("#BGA01 01 0 0 10 10 0 0", (false, false)),
        ("#BMP01 a.bmp\n#BMP01", (true, true)),
        ("#SETRANDOM 1\n#IF 1\n#BMP01 a.bmp\n#ENDIF", (true, false)),
        ("#SETRANDOM 1\n#IF 2\n#BMP01 a.bmp\n#ENDIF", (false, false)),
    ] {
        assert_eq!(read(&chart(defs)), want, "{defs:?}");
    }
}

/// A `#BMPxx` definition is no unknown header, with a file name or
/// without; a name with a three-character id is one, as `#WAV001` is.
#[test]
fn a_bmp_definition_is_no_unknown_header() {
    let unknown = |defs: &str| {
        let dir = tempfile::tempdir().unwrap();
        let text = format!("#PLAYER 1\n#TITLE t\n#BPM 120\n{defs}\n#00111:01\n");
        let loaded =
            bms_parser::load_bms(text.as_bytes(), dir.path(), &LoadOptions::default()).unwrap();
        loaded
            .warnings
            .into_iter()
            .filter_map(|w| match w.kind {
                bms_parser::WarningKind::UnknownHeader(name) => Some(name),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(unknown("#BMP01 a.bmp"), Vec::<String>::new());
    assert_eq!(unknown("#BMP01"), Vec::<String>::new());
    assert_eq!(unknown("#BMP001 a.bmp"), ["BMP001"]);
}

/// The stage file and back image are labels: the last declaration in the
/// branches taken, trimmed, kept as written (separators included) and
/// never resolved; each draw of a `#RANDOM` chart names its own.
#[test]
fn the_stage_file_and_back_image_follow_the_branch_taken() {
    let chart = |set: u32| {
        format!(
            "#PLAYER 1\n#TITLE t\n#BPM 120\n#STAGEFILE top.png\n#BACKBMP top.bmp\n\
             #SETRANDOM {set}\n\
             #IF 1\n#STAGEFILE one\\stage.png \t\n#BACKBMP one.bmp\n#ENDIF\n\
             #IF 2\n#STAGEFILE \u{3000}two.png\n#ENDIF\n#ENDRANDOM\n#00111:01\n"
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let labels = |set| {
        bms_parser::load_bms(chart(set).as_bytes(), dir.path(), &LoadOptions::default())
            .unwrap()
            .labels
    };
    let one = labels(1);
    assert_eq!(one.stagefile, "one\\stage.png");
    assert_eq!(one.backbmp, "one.bmp");
    let two = labels(2);
    assert_eq!(two.stagefile, "two.png");
    assert_eq!(two.backbmp, "top.bmp");
    let none = bms_parser::load_bms(
        b"#PLAYER 1\n#TITLE t\n#BPM 120\n#00111:01\n",
        dir.path(),
        &LoadOptions::default(),
    )
    .unwrap();
    assert_eq!(
        (none.labels.stagefile, none.labels.backbmp),
        (String::new(), String::new())
    );
}

/// `#BANNER` is a label like the stage file: the last declaration in the
/// branches taken, trimmed and kept as written, read without a warning.
#[test]
fn the_banner_follows_the_branch_taken() {
    let chart = |set: u32| {
        format!(
            "#PLAYER 1\n#TITLE t\n#BPM 120\n#BANNER top.jpg\n\
             #SETRANDOM {set}\n\
             #IF 2\n#BANNER \u{3000}two\\banner.bmp \t\n#ENDIF\n#ENDRANDOM\n#00111:01\n"
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let load = |set| {
        bms_parser::load_bms(chart(set).as_bytes(), dir.path(), &LoadOptions::default()).unwrap()
    };
    let one = load(1);
    assert_eq!(one.labels.banner, "top.jpg");
    // Line 4 is the `#BANNER`; the note's undefined sound warns on its own.
    assert!(
        one.warnings.iter().all(|w| w.line != Some(4)),
        "{:?}",
        one.warnings
    );
    assert_eq!(load(2).labels.banner, "two\\banner.bmp");
}

#[test]
fn the_preview_sound_follows_the_branch_taken() {
    let chart = |set: u32| {
        format!(
            "#PLAYER 1\n#TITLE t\n#BPM 120\n#PREVIEW top.ogg\n\
             #SETRANDOM {set}\n\
             #IF 2\n#PREVIEW \u{3000}two/preview.wav \t\n#ENDIF\n#ENDRANDOM\n#00111:01\n"
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let load = |set| {
        bms_parser::load_bms(chart(set).as_bytes(), dir.path(), &LoadOptions::default()).unwrap()
    };
    let one = load(1);
    assert_eq!(one.labels.preview, "top.ogg");
    assert!(
        one.warnings.iter().all(|w| w.line != Some(4)),
        "{:?}",
        one.warnings
    );
    assert_eq!(load(2).labels.preview, "two/preview.wav");
    let plain = bms_parser::load_bms(
        b"#PLAYER 1\n#TITLE t\n#BPM 120\n#00111:01\n",
        dir.path(),
        &LoadOptions::default(),
    )
    .unwrap();
    assert_eq!(plain.labels.preview, "");
}

#[test]
fn a_preview_sound_resolves_inside_its_chart_folder_only() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("chart");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("p.ogg"), b"x").unwrap();
    std::fs::write(root.path().join("outside.wav"), b"x").unwrap();
    let found = bms_parser::resolve_sound("p.wav", &dir).unwrap().unwrap();
    assert_eq!(found, dir.join("p.ogg").canonicalize().unwrap());
    assert_eq!(bms_parser::resolve_sound("none.wav", &dir).unwrap(), None);
    for escaping in ["../outside.wav", r"..\outside.wav", "sub/../../outside.wav"] {
        assert!(
            matches!(
                bms_parser::resolve_sound(escaping, &dir),
                Err(bms_parser::LoadError::SoundPathRejected { .. })
            ),
            "{escaping}"
        );
    }
    let absolute = root.path().join("outside.wav");
    assert!(bms_parser::resolve_sound(absolute.to_str().unwrap(), &dir).is_err());
}
