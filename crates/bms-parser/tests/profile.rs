use bms_model::{
    ChartProfile, KEY_LONG_BODY, KEY_LONG_HEAD, KEY_TAP, MINE, NOTE_BINS, NOTE_CATEGORIES,
    SCRATCH_LONG_BODY, SCRATCH_LONG_HEAD, SCRATCH_TAP, Speed, Tempo,
};
use bms_parser::{LoadOptions, Loaded, load_bms};

fn load_at(text: &str, twentieths: u32) -> Loaded {
    let dir = tempfile::tempdir().unwrap();
    let opts = LoadOptions {
        speed: Speed::from_twentieths(twentieths).unwrap(),
        ..LoadOptions::default()
    };
    load_bms(text.as_bytes(), dir.path(), &opts).unwrap()
}

fn load(text: &str) -> ChartProfile {
    load_at(text, 20).profile
}

fn bpm(n: i64) -> Option<Tempo> {
    Tempo::from_milli(n * 1_000)
}

fn rows(profile: &ChartProfile) -> Vec<(u32, Option<Tempo>)> {
    profile.speeds().iter().map(|r| (r.ms, r.tempo)).collect()
}

fn second(cells: &[(usize, u32)]) -> [u32; NOTE_CATEGORIES] {
    let mut s = [0; NOTE_CATEGORIES];
    for &(c, n) in cells {
        s[c] = n;
    }
    s
}

const NOTES: &str = "\
#BPM 120
#LNTYPE 1
#00011:00000100
#00052:00000001
#00116:01000000
#00156:00010001
#00153:01
#001D4:00000100
#00252:00010000000000000000
#00253:01
";

#[test]
fn notes_count_in_their_1x_seconds_whatever_the_speed() {
    let expected = [
        second(&[]),
        second(&[(KEY_TAP, 1), (KEY_LONG_HEAD, 1)]),
        second(&[
            (SCRATCH_TAP, 1),
            (SCRATCH_LONG_HEAD, 1),
            (KEY_LONG_HEAD, 1),
            (KEY_LONG_BODY, 1),
        ]),
        second(&[(SCRATCH_LONG_BODY, 1), (KEY_LONG_BODY, 2), (MINE, 1)]),
        second(&[(KEY_LONG_BODY, 2)]),
        second(&[]),
    ];
    let normal = load_at(NOTES, 20);
    assert_eq!(normal.chart.meta.length.0, 4_200_000);
    assert_eq!(normal.profile.seconds(), expected);
    assert_eq!(normal.profile.bin_seconds(), 1);
    let bins: Vec<[u16; NOTE_CATEGORIES]> = expected
        .iter()
        .map(|s| s.map(|c| u16::try_from(c).unwrap()))
        .collect();
    assert_eq!(normal.profile.bins(), bins);
    for (twentieths, key1) in [(30, 666_666), (10, 2_000_000)] {
        let at = load_at(NOTES, twentieths);
        assert_eq!(at.chart.lanes[1][0].time.0, key1);
        assert_eq!(at.profile, normal.profile, "at {twentieths}/20");
    }
}

#[test]
fn past_512_seconds_a_bin_takes_its_fullest_second() {
    let at_510 = load("#BPM 120\n#25511:01\n");
    assert_eq!(at_510.seconds().len(), 512);
    assert_eq!(at_510.bins().len(), NOTE_BINS);
    assert_eq!(at_510.bin_seconds(), 1);
    assert_eq!(at_510.bins()[510], [0, 0, 0, 0, 0, 1, 0]);

    let at_511 = load(
        "#BPM 120\n#LNTYPE 1\n#00011:01000000\n#00016:00000100\n\
         #00112:01000000\n#00113:00000100\n#00114:00000001\n\
         #00215:01000000\n#002D1:00000100\n#002D2:00000100\n\
         #00456:00000001\n#00453:00000001\n#00556:00010000\n#00553:00010000\n\
         #00514:00000100\n#25511:0001\n",
    );
    assert_eq!(at_511.seconds().len(), 513);
    assert_eq!(at_511.bin_seconds(), 2);
    assert_eq!(at_511.bins().len(), 257);
    let bins = at_511.bins();
    assert_eq!(bins[0], [0, 0, 0, 0, 0, 1, 0]);
    assert_eq!(bins[1], [0, 0, 0, 0, 0, 2, 0]);
    assert_eq!(bins[2], [0, 0, 0, 0, 0, 0, 2]);
    assert_eq!(bins[4], [1, 0, 0, 1, 0, 0, 0]);
    assert_eq!(bins[5], [0, 1, 0, 0, 1, 0, 0]);
    assert_eq!(bins[255], [0, 0, 0, 0, 0, 1, 0]);
    let drawn = bins.iter().filter(|b| b.iter().any(|&c| c > 0)).count();
    assert_eq!(drawn, 6);
}

#[test]
fn a_stop_with_a_tempo_change_stops_until_its_end() {
    let p = load("#BPM 120\n#STOP01 0.384\n#00011:01000001\n#00003:0000F000\n#00009:00000100\n");
    assert_eq!(
        rows(&p),
        [
            (0, bpm(120)),
            (1_000, None),
            (1_002, bpm(240)),
            (1_252, bpm(240))
        ]
    );
}

#[test]
fn any_positive_stop_stops_the_rows() {
    let with_change =
        load("#BPM 120\n#STOP01 0.096\n#00011:01000001\n#00003:0000F000\n#00009:00000100\n");
    assert_eq!(
        rows(&with_change),
        [
            (0, bpm(120)),
            (1_000, None),
            (1_000, bpm(240)),
            (1_250, bpm(240))
        ]
    );
    let alone = load("#BPM 120\n#STOP01 0.095904\n#00011:01000001\n#00009:00000100\n");
    assert_eq!(
        rows(&alone),
        [
            (0, bpm(120)),
            (1_000, None),
            (1_000, bpm(120)),
            (1_500, bpm(120))
        ]
    );
    let fractional = load_at(
        "#BPM 180\n#STOP01 0.143928\n#00011:01000001\n#00009:00000100\n",
        20,
    );
    let points: Vec<i64> = fractional
        .chart
        .timeline
        .points()
        .iter()
        .map(|p| p.at.0)
        .collect();
    assert_eq!(points, [0, 666_666, 667_666, 1_000_999]);
    assert_eq!(
        rows(&fractional.profile),
        [
            (0, bpm(180)),
            (666, None),
            (667, bpm(180)),
            (1_000, bpm(180))
        ]
    );
}

#[test]
fn a_stop_resumes_at_its_end() {
    let text = "#BPM 120\n#STOP01 48\n#00011:01\n#00009:00000001\n#00111:00000100\n";
    let expected = [
        (0, bpm(120)),
        (1_500, None),
        (2_000, bpm(120)),
        (3_500, bpm(120)),
    ];
    assert_eq!(rows(&load(text)), expected);
    for twentieths in [30, 10] {
        assert_eq!(rows(&load_at(text, twentieths).profile), expected);
    }
}

#[test]
fn a_trailing_bar_line_is_the_last_point() {
    let loaded = load_at("#BPM 120\n#00011:0001\n#00201:01\n", 20);
    assert!(loaded.chart.bgm.is_empty());
    assert_eq!(rows(&loaded.profile), [(0, bpm(120)), (4_000, bpm(120))]);
}

#[test]
fn a_change_at_zero_adds_a_row_and_an_equal_tempo_none() {
    let changes = load("#BPM 120\n#00003:3C005A00\n#00011:00000001\n");
    assert_eq!(
        rows(&changes),
        [
            (0, bpm(120)),
            (0, bpm(60)),
            (2_000, bpm(90)),
            (2_666, bpm(90))
        ]
    );
    let equal = load("#BPM 120\n#00003:78007800\n#00011:00000001\n");
    assert_eq!(rows(&equal), [(0, bpm(120)), (1_500, bpm(120))]);
}
