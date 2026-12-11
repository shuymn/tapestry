use bms_model::{ChartSummary, Tempo, TimeUs};
use bms_parser::{
    ChartMode, Limits, LoadError, LoadOptions, load_bms, read_header, read_listing, read_scanned,
    summarize,
};
use proptest::prelude::*;

fn mode(text: &str) -> ChartMode {
    read_listing(text.as_bytes(), &Limits::default())
        .unwrap()
        .mode
}

fn load(text: &str, seed: u64) -> Result<bms_parser::Loaded, LoadError> {
    let dir = tempfile::tempdir().unwrap();
    let opts = LoadOptions {
        seed,
        ..LoadOptions::default()
    };
    load_bms(text.as_bytes(), dir.path(), &opts)
}

fn two_player_refusal<T>(loaded: &Result<T, LoadError>) -> bool {
    matches!(loaded, Err(LoadError::Unsupported { what, .. }) if what.starts_with("2P lane"))
}

#[test]
fn the_mode_follows_the_objects_of_every_branch() {
    use ChartMode::{FiveKey, SevenKey, TwoPlayer};
    let cases = [
        ("#TITLE only a header\n", FiveKey),
        ("#BPM 120\n#00111:01\n#00116:01\n#00115:01\n", FiveKey),
        ("#00117:01\n#00101:01\n", FiveKey),
        ("#00118:01\n", SevenKey),
        ("#00119:01\n", SevenKey),
        ("#00138:01\n", SevenKey),
        ("#00139:01\n", SevenKey),
        ("#00158:01\n", SevenKey),
        ("#001D9:01\n", SevenKey),
        ("#001d8:01\n", SevenKey),
        ("#00118:01\n#00121:01\n", TwoPlayer),
        ("#00141:01\n", TwoPlayer),
        ("#00161:01\n", TwoPlayer),
        ("#001E1:01\n", TwoPlayer),
        ("#001e9:01\n", TwoPlayer),
        ("#RANDOM 2\n#IF 1\n#00118:01\n#ENDIF\n", SevenKey),
        ("#RANDOM 2\n#IF 1\n#00121:01\n#ENDIF\n", TwoPlayer),
        ("#RANDOM 1\n#IF 2\n#00118:01\n#ENDIF\n", SevenKey),
        ("#RANDOM 1\n#IF 2\n#00121:01\n#ENDIF\n", TwoPlayer),
        ("#00121:00\n#00118:01\n", SevenKey),
        ("#00121:??\n#00118:01\n", SevenKey),
        ("#00121:0\n#00118:01\n", SevenKey),
        ("#00118:00\n", FiveKey),
        ("#00118:??\n", FiveKey),
        ("#00118:0\n", FiveKey),
        ("#00121: 00 \n", FiveKey),
        ("#00118: 01 \n", SevenKey),
        ("#PLAYER 3\n#00118:01\n", SevenKey),
        ("#PLAYER 1\n#00121:01\n", TwoPlayer),
        ("#PLAYER 3\n", FiveKey),
    ];
    for (text, expected) in cases {
        assert_eq!(mode(text), expected, "{text:?}");
    }
}

#[test]
fn the_listing_says_whether_a_chart_draws() {
    let random = |text: &str| {
        read_listing(text.as_bytes(), &Limits::default())
            .unwrap()
            .random
    };
    assert!(!random("#00111:01\n"));
    assert!(random("#RANDOM 2\n"));
    assert!(random("#random 2\n"));
    assert!(random("#SETRANDOM 2\n"));
    assert!(random("#RANDOM 2\n#IF 1\n#RANDOM 3\n#ENDIF\n"));
    assert!(random("#IF 1\n#RANDOM 3\n#ENDIF\n"));
}

#[test]
fn read_header_is_the_listings_header() {
    let text = "#TITLE Outer\n#00121:01\n#IF 1\n#TITLE Inner\n#ENDIF\n#GENRE g\n";
    let limits = Limits::default();
    assert_eq!(
        read_header(text.as_bytes(), &limits).unwrap(),
        read_listing(text.as_bytes(), &limits).unwrap().header
    );
    let too_small = Limits {
        max_file_bytes: 1,
        ..Limits::default()
    };
    assert!(matches!(
        read_listing(text.as_bytes(), &too_small),
        Err(LoadError::FileTooLarge { .. })
    ));
    assert!(matches!(
        summarize(text.as_bytes(), &too_small),
        Err(LoadError::FileTooLarge { .. })
    ));
}

#[test]
fn an_invalid_pair_on_a_two_player_lane_loads_and_lists() {
    let text = "#BPM 120\n#00111:01\n#00118:01\n#00121:??\n";
    assert!(load(text, 0).is_ok());
    assert_eq!(mode(text), ChartMode::SevenKey);
}

#[test]
fn a_two_player_object_read_on_every_draw_is_refused_and_two_player() {
    let text = "#BPM 120\n#00111:01\n#00121:01\n";
    assert!(two_player_refusal(&load(text, 0)));
    assert_eq!(mode(text), ChartMode::TwoPlayer);
}

#[test]
fn a_four_x_object_is_two_player_though_the_loader_takes_the_chart() {
    let text = "#BPM 120\n#00111:01\n#00141:01\n";
    assert!(load(text, 0).is_ok());
    assert_eq!(mode(text), ChartMode::TwoPlayer);
}

#[test]
fn the_mode_is_no_part_of_general_playability() {
    let valid = "#BPM 120\n#00111:01\n";
    assert_eq!(mode(valid), ChartMode::FiveKey);
    assert!(load(valid, 0).is_ok());
    let refused = "#BPM 0\n#00111:01\n";
    assert_eq!(mode(refused), ChartMode::FiveKey);
    assert!(load(refused, 0).is_err());
    assert!(!two_player_refusal(&load(refused, 0)));
}

const CHART: &str = "\
#BPM 120
#LNTYPE 1
#WAV01 a.wav
#BPM01 240
#00111:01
#00118:01
#00152:0101
#001D3:01
#00208:01
#00311:01
";

#[test]
fn a_summary_counts_and_times_the_chart() {
    let s = summarize(CHART.as_bytes(), &Limits::default()).unwrap();
    assert_eq!((s.taps, s.longs, s.mines), (3, 1, 1));
    assert_eq!(s.length, TimeUs(5_000_000));
    assert_eq!(s.tempo_start, s.tempo_min);
    assert!(s.tempo_max > s.tempo_min);
    assert_eq!(s, ChartSummary::of(&load(CHART, 0).unwrap().chart));
}

#[test]
fn a_summary_ends_at_a_long_notes_tail_with_exact_tempos() {
    let text = "\
#BPM 120
#LNTYPE 1
#WAV01 a.wav
#BPM01 240
#BPM02 60
#00108:01
#00208:02
#00151:01
#00212:01
#00351:01
";
    let exact = |bpm: u128| Tempo::from_units(bpm * Tempo::UNITS_PER_BPM).unwrap();
    let expected = ChartSummary {
        taps: 1,
        longs: 1,
        mines: 0,
        length: TimeUs(7_000_000),
        last_note_end: TimeUs(7_000_000),
        tempo_start: exact(120),
        tempo_min: exact(60),
        tempo_max: exact(240),
    };
    assert_eq!(
        summarize(text.as_bytes(), &Limits::default()).unwrap(),
        expected
    );
    assert_eq!(ChartSummary::of(&load(text, 0).unwrap().chart), expected);
}

#[test]
fn the_length_takes_a_declared_bgm_after_the_last_note() {
    let length = |text: &str| {
        let s = summarize(text.as_bytes(), &Limits::default()).unwrap();
        assert_eq!(s, ChartSummary::of(&load(text, 0).unwrap().chart));
        s.length
    };
    let base = "#BPM 120\n#WAV01 a.wav\n#00011:01\n";
    assert_eq!(length(base), TimeUs(0));
    assert_eq!(length(&format!("{base}#00201:01\n")), TimeUs(4_000_000));
    assert_eq!(length(&format!("{base}#00201:ZZ\n")), TimeUs(0));
}

#[test]
fn a_summary_needs_no_folder_and_refuses_what_a_name_alone_refuses() {
    let missing = std::env::temp_dir().join("tapestry-no-such-folder-for-a-summary");
    let opts = LoadOptions::default();
    assert!(matches!(
        load_bms(CHART.as_bytes(), &missing, &opts),
        Err(LoadError::ChartDir { .. })
    ));
    assert!(summarize(CHART.as_bytes(), &Limits::default()).is_ok());
    let leaving = "#BPM 120\n#WAV01 ../a.wav\n#00111:01\n";
    let is_rejected =
        |r: Result<(), LoadError>| matches!(r, Err(LoadError::SoundPathRejected { .. }));
    assert!(is_rejected(load(leaving, 0).map(|_| ())));
    assert!(is_rejected(
        summarize(leaving.as_bytes(), &Limits::default()).map(|_| ())
    ));
}

#[test]
fn read_scanned_is_the_listing_and_the_summary() {
    let limits = Limits::default();
    let scanned = read_scanned(CHART.as_bytes(), &limits).unwrap();
    assert_eq!(
        scanned.listing,
        read_listing(CHART.as_bytes(), &limits).unwrap()
    );
    assert_eq!(
        scanned.summary.unwrap(),
        summarize(CHART.as_bytes(), &limits).unwrap()
    );
    let refused = read_scanned(b"#BPM 0\n#00138:01\n", &limits).unwrap();
    assert_eq!(refused.listing.mode, ChartMode::SevenKey);
    assert!(refused.summary.is_err());
}

#[test]
fn read_scanned_reads_the_text_and_stop_facts() {
    let facts = |extra: &str| {
        let text = format!("#BPM 120\n#00111:01\n#00211:01\n{extra}");
        read_scanned(text.as_bytes(), &Limits::default())
            .unwrap()
            .facts
            .map(|f| (f.text, f.stop))
    };
    let some = |text, stop| Some((text, stop));
    assert_eq!(facts(""), some(false, false));
    assert_eq!(facts("#TEXT01 hello\n#00199:01\n"), some(true, false));
    assert_eq!(facts("#TEXT01 hello\n"), some(false, false));
    assert_eq!(facts("#TEXT01 hello\n#00199:02\n"), some(false, false));
    assert_eq!(facts("#TEXT01\n#00199:01\n"), some(false, false));
    assert_eq!(
        facts("#TEXT01 hello\n#TEXT01\n#00199:01\n"),
        some(false, false)
    );
    assert_eq!(facts("#STOP01 48\n#00109:01\n"), some(false, true));
    assert_eq!(facts("#STOP01 0\n#00109:01\n"), some(false, false));
    assert_eq!(facts("#STOP01 48\n"), some(false, false));
    assert_eq!(facts("#STOP01 48\n#00109:02\n"), some(false, false));
    assert_eq!(facts("#STOP01 48\n#00509:01\n"), some(false, false));
    let branch = |n| format!("#STOP01 48\n#RANDOM 2\n#IF {n}\n#00109:01\n#ENDIF\n");
    assert_eq!(facts(&branch(2)), some(false, true));
    assert_eq!(facts(&branch(1)), some(false, false));
    let refused = read_scanned(b"#BPM 0\n#00138:01\n", &Limits::default()).unwrap();
    assert_eq!(refused.facts, None);
}

#[test]
fn read_scanned_carries_the_profile_and_main_tempo() {
    let limits = Limits::default();
    let scanned = read_scanned(CHART.as_bytes(), &limits).unwrap();
    let loaded = load(CHART, 0).unwrap();
    let (p, play) = (scanned.profile.as_ref().unwrap(), &loaded.profile);
    assert_eq!(
        (
            p.seconds(),
            p.bins(),
            p.bin_seconds(),
            p.speeds(),
            p.length_ms()
        ),
        (
            play.seconds(),
            play.bins(),
            play.bin_seconds(),
            play.speeds(),
            play.length_ms()
        )
    );
    assert!(p.row_bins().is_empty() && p.row_identity().is_none());
    assert_eq!(play.row_bins().len(), loaded.chart.timeline.points().len());
    let main = bms_model::main_tempo(&loaded.chart, |_| true, bms_model::MAIN_HISTOGRAM_LIMIT).ok();
    assert!(main.is_some());
    assert_eq!(scanned.main, main);
    let refused = read_scanned(b"#BPM 0\n#00138:01\n", &limits).unwrap();
    assert!(refused.profile.is_none() && refused.main.is_none());
}

#[test]
fn read_scanned_carries_the_seed_0_judgment_headers() {
    let limits = Limits::default();
    let s = read_scanned(b"#RANK 3\n#DEFEXRANK 120\n#BPM 120\n#00111:01\n", &limits).unwrap();
    assert_eq!(
        rules::HeaderPolicy::DefExRankFirst
            .read(&s.judgment_headers)
            .rank,
        Some(rules::JudgeRank::DefExRankMilli(120_000))
    );
    assert_eq!(s.judgment_headers.len(), 2);
    let refused = read_scanned(b"#RANK 3\n#BPM 0\n#00138:01\n", &limits).unwrap();
    assert!(refused.summary.is_err());
    assert!(refused.judgment_headers.is_empty());
}

fn line() -> impl Strategy<Value = String> {
    let channel = prop::sample::select(vec![
        "11", "16", "18", "19", "38", "52", "58", "D1", "D8", "21", "28", "41", "61", "E1", "01",
    ]);
    let data = prop::sample::select(vec!["01", "00", "??", "0", "0001", "ZZ"]);
    let object = (0..3_u32, channel, data).prop_map(|(m, c, d)| format!("#00{m}{c}:{d}"));
    prop_oneof![
        4 => object,
        1 => (1..4_u32).prop_map(|n| format!("#RANDOM {n}")),
        2 => (1..4_u32).prop_map(|k| format!("#IF {k}")),
        2 => Just("#ENDIF".to_owned()),
        1 => Just("#ELSE".to_owned()),
    ]
}

proptest! {
    #[test]
    fn listing_and_summary_agree_with_the_loader(lines in prop::collection::vec(line(), 0..16)) {
        let text = format!("#BPM 120\n#WAV01 a.wav\n#LNTYPE 1\n{}\n", lines.join("\n"));
        let listed = mode(&text);
        for seed in 0..8 {
            let loaded = load(&text, seed);
            if listed != ChartMode::TwoPlayer {
                prop_assert!(!two_player_refusal(&loaded), "{text}");
            }
            if two_player_refusal(&loaded) {
                prop_assert_eq!(listed, ChartMode::TwoPlayer, "{}", text);
            }
            if seed == 0 {
                let summary = summarize(text.as_bytes(), &Limits::default());
                match &loaded {
                    Ok(l) => prop_assert_eq!(summary, Ok(ChartSummary::of(&l.chart))),
                    Err(e) => prop_assert_eq!(summary.as_ref().err(), Some(e)),
                }
            }
        }
    }
}

#[test]
fn read_scanned_carries_the_seed_0_labels() {
    let limits = Limits::default();
    let text = b"#STAGEFILE top.png\n#SETRANDOM 2\n#IF 1\n#BANNER one.png\n#ENDIF\n\
                 #IF 2\n#BANNER two.png\n#ENDIF\n#ENDRANDOM\n#BPM 120\n#00111:01\n";
    let labels = read_scanned(text, &limits).unwrap().labels.unwrap();
    assert_eq!(
        (labels.stagefile.as_str(), labels.banner.as_str()),
        ("top.png", "two.png")
    );
    let refused = read_scanned(b"#STAGEFILE a.png\n#BPM 0\n#00138:01\n", &limits).unwrap();
    assert!(refused.summary.is_err());
    assert_eq!(refused.labels, None);
}

fn preview(text: &str) -> bms_model::ChartProfile {
    read_scanned(text.as_bytes(), &Limits::default())
        .unwrap()
        .profile
        .unwrap()
}

const NINE: &str = "#BPM 240\n#00011:010101010101010101\n";

#[test]
fn hidden_notes_and_bga_lengthen_the_preview() {
    for (channel, seconds) in [("31", 6), ("39", 6), ("04", 6), ("07", 6), ("06", 2)] {
        let text = format!("{NINE}#004{channel}:0001000000\n");
        assert_eq!(preview(&text).seconds().len(), seconds, "channel {channel}");
        let loaded = load(&text, 0).unwrap();
        assert_eq!(loaded.profile.seconds().len(), 2, "play keeps its length");
        assert_eq!(loaded.chart.meta.length, TimeUs(888_888));
    }
    assert_eq!(preview(NINE).seconds().len(), 2);
}

#[test]
fn scroll_changes_reach_the_preview_rows() {
    let text = "#BPM 120\n#SCROLL01 0.5\n#SCROLL02 2\n\
         #00011:01010101\n#000SC:0001\n#00111:01\n#001SC:0203\n#00211:01\n";
    let one = bms_model::SCROLL_ONE;
    assert_eq!(
        preview(text).speeds().to_vec(),
        [
            speed_row(0, 120, one),
            speed_row(1_000, 120, one / 2),
            speed_row(2_000, 120, 2 * one),
            speed_row(4_000, 120, 2 * one)
        ]
    );
    let loaded = load(text, 0).unwrap();
    assert_eq!(
        loaded.profile.speeds().to_vec(),
        [speed_row(0, 120, one), speed_row(4_000, 120, one)]
    );
    let plain = "#BPM 120\n#00011:01010101\n#00111:01\n#00211:01\n";
    assert_eq!(
        load(plain, 0).unwrap().chart.identity.resolved_hash,
        loaded.chart.identity.resolved_hash,
        "the play chart is the same without them"
    );
}

#[test]
fn a_preview_object_past_the_cap_is_left_out() {
    let text = "#BPM 60
#00011:01
#99904:01
";
    let scanned = read_scanned(text.as_bytes(), &Limits::default()).unwrap();
    assert!(scanned.summary.is_ok());
    assert_eq!(scanned.profile.unwrap().seconds().len(), 2);
    assert!(load(text, 0).is_ok());
}

fn speed_row(ms: u32, bpm: i64, scroll: i128) -> bms_model::SpeedRow {
    bms_model::SpeedRow {
        ms,
        tempo: Some(Tempo::from_milli(bpm * 1_000).unwrap()),
        scroll,
    }
}

#[test]
fn a_tempo_change_past_plays_end_reaches_the_preview() {
    let text = "#BPM 120\n#00011:01\n#00103:F0\n#00231:01\n";
    let one = bms_model::SCROLL_ONE;
    let p = preview(text);
    assert_eq!(
        p.speeds().to_vec(),
        [
            speed_row(0, 120, one),
            speed_row(2_000, 240, one),
            speed_row(3_000, 240, one)
        ]
    );
    assert_eq!(p.length_ms(), 3_000);
    let loaded = load(text, 0).unwrap();
    assert_eq!(loaded.profile.speeds().to_vec(), [speed_row(0, 120, one)]);
    assert_eq!(loaded.chart.meta.length, TimeUs(0));
}

#[test]
fn a_late_scroll_change_does_not_lengthen_the_content() {
    let text = "#BPM 120\n#SCROLL01 2\n#00011:01\n#00103:F0\n#00231:01\n#003SC:01\n";
    let p = preview(text);
    assert_eq!(p.length_ms(), 3_000);
    assert_eq!(
        p.speeds().last(),
        Some(speed_row(4_000, 240, 2 * bms_model::SCROLL_ONE))
    );
}

#[test]
fn zero_and_negative_scroll_reach_the_rows() {
    let text = "#BPM 120\n#SCROLL01 0\n#SCROLL02 -1\n#00011:01010101\n#000SC:0001\n\
         #001SC:02\n#00111:01\n";
    let one = bms_model::SCROLL_ONE;
    assert_eq!(
        preview(text).speeds().to_vec(),
        [
            speed_row(0, 120, one),
            speed_row(1_000, 120, 0),
            speed_row(2_000, 120, -one)
        ]
    );
}

#[test]
fn a_trailing_tempo_change_reaches_the_preview() {
    let text = "#BPM 120\n#00019:01\n#00003:00F00000\n";
    let one = bms_model::SCROLL_ONE;
    assert_eq!(
        preview(text).speeds().to_vec(),
        [speed_row(0, 120, one), speed_row(500, 240, one)]
    );
    assert_eq!(
        load(text, 0).unwrap().profile.speeds().to_vec(),
        [speed_row(0, 120, one)]
    );
}

#[test]
fn a_trailing_stop_reaches_the_preview() {
    let text = "#BPM 120\n#STOP01 48\n#00019:01\n#00009:0001\n";
    let one = bms_model::SCROLL_ONE;
    let stopped = bms_model::SpeedRow {
        ms: 1_000,
        tempo: None,
        scroll: one,
    };
    assert_eq!(
        preview(text).speeds().to_vec(),
        [speed_row(0, 120, one), stopped, speed_row(1_500, 120, one)]
    );
    assert_eq!(
        load(text, 0).unwrap().profile.speeds().to_vec(),
        [speed_row(0, 120, one)]
    );
}

#[test]
fn a_written_measure_keeps_its_bar_line_in_the_preview() {
    let base = "#BPM 150\n#00019:01\n#00003:00C8\n";
    let one = bms_model::SCROLL_ONE;
    let to_bar = [
        speed_row(0, 150, one),
        speed_row(800, 200, one),
        speed_row(3_800, 200, one),
    ];
    let cases = [
        ("#00306:000001\n", true),
        ("#00399:0102\n", true),
        ("#00317:01\n", true),
        ("#00301:\n", true),
        ("#00304:0000\n", true),
        ("#00302:0.75\n", true),
        ("#SETRANDOM 1\n#IF 1\n#00306:01\n#ENDIF\n", true),
        ("#SETRANDOM 1\n#IF 2\n#00306:01\n#ENDIF\n", false),
    ];
    let ends = |pick: &dyn Fn(&str, bool) -> Option<bms_model::SpeedRow>| -> Vec<_> {
        cases
            .iter()
            .map(|&(line, w)| (line, pick(line, w)))
            .collect()
    };
    assert_eq!(
        ends(&|line, _| preview(&format!("{base}{line}")).speeds().last()),
        ends(&|_, writes| Some(if writes { to_bar[2] } else { to_bar[1] }))
    );
    for (line, writes) in cases {
        let text = format!("{base}{line}");
        let p = preview(&text);
        let rows = if writes { &to_bar[..] } else { &to_bar[..2] };
        assert_eq!(p.speeds().to_vec(), rows, "{line:?}");
        assert_eq!(p.length_ms(), 0, "{line:?}");
        assert_eq!(p.seconds(), preview(base).seconds(), "{line:?}");
        let (with, without) = (load(&text, 0).unwrap(), load(base, 0).unwrap());
        assert_eq!(with.profile, without.profile, "{line:?}");
        assert_eq!(
            with.chart.meta.length, without.chart.meta.length,
            "{line:?}"
        );
    }
    let poor = format!("{base}#00306:000001\n");
    assert_eq!(
        load(&poor, 0).unwrap().chart.identity.resolved_hash,
        load(base, 0).unwrap().chart.identity.resolved_hash
    );
}

#[test]
fn an_undefined_scroll_change_is_no_point() {
    let base = "#BPM 120\n#STOP01 48\n#00011:01\n#00009:00000001\n#00111:00000100\n#00131:01\n";
    let with = format!("{base}#001SC:0001\n");
    assert_eq!(preview(&with).speeds(), preview(base).speeds());
    assert_eq!(preview(&with).seconds(), preview(base).seconds());
    let tail = "#BPM 60\n#00011:01\n#00131:01\n";
    assert_eq!(preview(tail).seconds().len(), 6);
    let written = preview(&format!("{tail}#004SC:01\n"));
    assert_eq!(written.seconds().len(), 6);
    let one = bms_model::SCROLL_ONE;
    assert_eq!(
        written.speeds().to_vec(),
        [speed_row(0, 60, one), speed_row(16_000, 60, one)]
    );
}

#[test]
fn a_written_measure_past_the_cap_leaves_the_preview_as_plays() {
    let tail = "#BPM 60\n#00011:01\n#00131:01\n";
    let plain = load(tail, 0).unwrap();
    let past = format!("{tail}#999SC:01\n");
    let p = preview(&past);
    assert_eq!(p.seconds(), plain.profile.seconds());
    assert_eq!(p.speeds(), plain.profile.speeds());
    assert_eq!(p.length_ms(), plain.profile.length_ms());
    let loaded = load(&past, 0).unwrap();
    assert_eq!(loaded.profile, plain.profile);
    assert_eq!(loaded.chart.meta.length, plain.chart.meta.length);
    let comment = preview(&format!("{tail}#999 comment\n"));
    assert_eq!(comment.seconds().len(), 6);
    assert_eq!(comment, preview(tail));
}

#[test]
fn a_scroll_change_applies_at_its_own_row() {
    let text = "#BPM 120\n#SCROLL01 0.5\n#00002:0.0000001\n#00019:01\n#00003:00F00000\n\
                #000SC:00010000\n#00119:0001\n";
    let one = bms_model::SCROLL_ONE;
    assert_eq!(
        preview(text).speeds().to_vec(),
        [speed_row(0, 120, one), speed_row(500, 240, one / 2)]
    );
}

#[test]
fn scroll_changes_inside_one_microsecond_stay_apart() {
    let text = "#BPM 120\n#SCROLL01 0.5\n#SCROLL02 2\n#00002:0.0000001\n#000SC:0102\n#00111:01\n";
    let one = bms_model::SCROLL_ONE;
    assert_eq!(
        preview(text).speeds().to_vec(),
        [
            speed_row(0, 120, one),
            speed_row(0, 120, one / 2),
            speed_row(0, 120, 2 * one)
        ]
    );
}

#[test]
fn the_later_scroll_change_at_a_position_wins() {
    let text = "#BPM 120\n#SCROLL01 0.5\n#SCROLL02 2\n#00011:01\n#001SC:01\n#001SC:02\n#00111:01\n";
    let one = bms_model::SCROLL_ONE;
    assert_eq!(
        preview(text).speeds().to_vec(),
        [speed_row(0, 120, one), speed_row(2_000, 120, 2 * one)]
    );
}
