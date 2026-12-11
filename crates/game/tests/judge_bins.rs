mod common;

use bms_model::{
    Chart, ChartBuilder, ChartProfile, ChartSummary, ChartTimeline, Lane, NoteKind, Speed, TimeUs,
    TimelinePoint,
};
use common::{MS, device, judgments, lane, offset_taps, press, release, tap_time};
use eval::{InputStart, JudgeEvent, JudgeEventKind, PhysicalInputEvent};
use game::{JUDGE_CHANNELS, JudgeBins, Logic, LogicConfig, RenderSide, ResultBasis, Timelines};
use input::{SourceReader, SourceWriter, source_queue};
use replay::verify::Coverage;
use rules::{Judgment, RulePreset};

type Channels = [u32; JUDGE_CHANNELS];

fn with_length(mut chart: Chart) -> Chart {
    chart.meta.length = ChartSummary::of(&chart).length;
    chart
}

struct Play<'a> {
    logic: Logic<'a, SourceReader>,
    side: RenderSide,
    writer: SourceWriter,
    inputs: Vec<PhysicalInputEvent>,
    stream: Vec<JudgeEvent>,
}

impl<'a> Play<'a> {
    fn new(
        chart: &'a Chart,
        rule: &'a RulePreset,
        dev: &'a eval::DeviceProfile,
        section: Option<&eval::Section>,
        effects: usize,
        mut inputs: Vec<PhysicalInputEvent>,
    ) -> Self {
        let (writer, reader) = source_queue(4_096);
        let (logic, side) = Logic::with_section(
            chart,
            rule,
            dev,
            &InputStart::default(),
            section,
            vec![reader],
            LogicConfig {
                judge: eval::JudgeAssist::Off,
                ln_mode: bms_model::LnMode::Ln,
                inputs: 4_096,
                effects,
            },
            Vec::new(),
        )
        .unwrap();
        inputs.sort_by_key(|e| e.received);
        Self {
            logic,
            side,
            writer,
            inputs,
            stream: Vec::new(),
        }
    }

    fn step(&mut self, until: i64) {
        let n = self
            .inputs
            .iter()
            .take_while(|e| e.received.0 <= until)
            .count();
        for ev in self.inputs.drain(..n) {
            self.writer.push(ev).unwrap();
        }
        self.writer.publish(TimeUs(until));
        self.logic.advance_to(TimeUs(until));
        self.stream.extend_from_slice(self.logic.events());
    }

    fn bins(&mut self) -> JudgeBins {
        (*self.side.view().judge_bins).clone()
    }
}

fn totals(bins: &[Channels]) -> Channels {
    let mut t = [0; JUDGE_CHANNELS];
    for b in bins {
        for (t, &c) in t.iter_mut().zip(b) {
            *t += c;
        }
    }
    t
}

fn sum(c: &Channels) -> u32 {
    c.iter().sum()
}

fn t2_chart() -> Chart {
    let mut b = ChartBuilder::new(150_000)
        .tap(lane(1), TimeUs(1_200 * MS))
        .tap(lane(2), TimeUs(1_500 * MS))
        .tap(lane(3), TimeUs(1_800 * MS));
    for i in 0..23_i64 {
        let l = lane(u8::try_from(i % 7).unwrap() + 1);
        b = b.tap(l, TimeUs((2_000 + 40 * i) * MS));
    }
    with_length(
        b.long(lane(4), TimeUs(3_200 * MS), TimeUs(3_800 * MS))
            .tap(lane(5), TimeUs(3_500 * MS))
            .mine(lane(6), TimeUs(3_400 * MS), 3)
            .build()
            .unwrap(),
    )
}

fn t2_inputs(num: i64, den: i64) -> Vec<PhysicalInputEvent> {
    let at = |ms: i64| ms * MS * den / num;
    let mut v = Vec::new();
    for (l, p, r) in [
        (1, 1_200, 1_250),
        (2, 1_470, 1_550),
        (3, 1_950, 2_000),
        (1, 2_070, 2_090),
        (3, 2_110, 2_130),
        (5, 3_200, 3_230),
        (4, 3_225, 3_680),
        (6, 3_390, 3_420),
    ] {
        v.push(press(at(p), 0, lane(l)));
        v.push(release(at(r), 0, lane(l)));
    }
    v
}

const PG: usize = 0;
const GR_E: usize = 1;
const BD_E: usize = 3;
const GR_L: usize = 5;
const GD_L: usize = 6;
const BD_L: usize = 7;
const PR_L: usize = 8;

fn ch(pairs: &[(usize, u32)]) -> Channels {
    let mut c = [0; JUDGE_CHANNELS];
    for &(i, n) in pairs {
        c[i] = n;
    }
    c
}

#[test]
fn each_judged_note_counts_once_in_its_bin_and_channel() {
    let chart = t2_chart();
    let profile = ChartProfile::of(&chart, &[]);
    assert_eq!(profile.bins().len(), 5);
    let rule = rules::tapestry();
    let dev = device(&[0]);
    let mut p = Play::new(&chart, &rule, &dev, None, 1_024, t2_inputs(1, 1));
    assert!(p.logic.bin_judgments(&chart, &profile));
    let ready = p.bins();
    assert!(ready.available);
    assert_eq!(totals(&ready.bins), [0; JUDGE_CHANNELS]);

    for until in (100..=2_300).step_by(100) {
        p.step(until * MS);
    }
    let at_2300 = p.bins();
    assert_eq!(at_2300.bins[0], [0; JUDGE_CHANNELS]);
    assert_eq!(at_2300.bins[1], ch(&[(PG, 1), (GR_E, 1), (PR_L, 1)]));
    assert_eq!(at_2300.bins[2], ch(&[(BD_E, 1), (GD_L, 1), (PR_L, 2)]));
    assert_eq!(at_2300.bins[3], [0; JUDGE_CHANNELS]);
    assert_eq!(at_2300.bins[4], [0; JUDGE_CHANNELS]);

    for until in (2_400..=3_500).step_by(100) {
        p.step(until * MS);
    }
    let at_3500 = p.bins();
    assert_eq!(
        at_3500.bins[3], [0; JUDGE_CHANNELS],
        "the LN held, the tap pending"
    );

    for until in (3_600..=5_000).step_by(100) {
        p.step(until * MS);
    }
    let end = p.bins();
    assert_eq!(end.bins[1], ch(&[(PG, 1), (GR_E, 1), (PR_L, 1)]));
    assert_eq!(end.bins[2], ch(&[(BD_E, 1), (GD_L, 1), (PR_L, 21)]));
    assert_eq!(end.bins[3], ch(&[(GR_E, 1), (PR_L, 1)]));
    assert!(end.bins[5..].iter().all(|b| *b == [0; JUDGE_CHANNELS]));
    let judged = p.logic.view().tally.counts;
    let tally = judged.perfect + judged.great + judged.good + judged.bad + judged.poor;
    assert_eq!(sum(&totals(&end.bins)), 28);
    assert_eq!(tally, 28);

    let mut got = judgments(&p.stream);
    got.sort_by_key(|&(l, n, ..)| (l, n));
    let expect_head = [
        (1, 0, Judgment::Perfect, Some(0)),
        (1, 1, Judgment::Good, Some(70 * MS)),
        (2, 0, Judgment::Great, Some(-30 * MS)),
        (3, 0, Judgment::Poor, None),
        (3, 1, Judgment::Bad, Some(-130 * MS)),
    ];
    for e in expect_head {
        assert!(got.contains(&e), "{e:?} not in {got:?}");
    }
    let ln = p
        .stream
        .iter()
        .find_map(|e| match e.kind {
            JudgeEventKind::Judged {
                lane: l,
                judgment,
                deviation,
                release,
                ..
            } if l == lane(4) && judgment != Judgment::Poor => Some((judgment, deviation, release)),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        ln,
        (
            Judgment::Great,
            Some(TimeUs(25 * MS)),
            Some(TimeUs(-120 * MS))
        )
    );
    let empty: Vec<i64> = p
        .stream
        .iter()
        .filter(|e| matches!(e.kind, JudgeEventKind::EmptyPoor { .. }))
        .map(|e| e.time.0 / MS)
        .collect();
    assert_eq!(empty, [2_110, 3_200]);
    let mines = p
        .stream
        .iter()
        .filter(|e| matches!(e.kind, JudgeEventKind::MineHit { .. }))
        .count();
    assert_eq!(mines, 1);
}

#[test]
fn the_side_is_the_tallys_and_a_bad_head_counts_at_its_press() {
    let chart = with_length(
        ChartBuilder::new(150_000)
            .tap(lane(1), TimeUs(1_000 * MS))
            .long(lane(2), TimeUs(2_000 * MS), TimeUs(4_000 * MS))
            .build()
            .unwrap(),
    );
    let profile = ChartProfile::of(&chart, &[]);
    let mut rule = rules::tapestry();
    rule.tables.keys.windows.perfect = rules::Window::symmetric(400);
    rule.validate().unwrap();
    let dev = device(&[0]);
    let inputs = vec![
        press(1_000 * MS + 500, 0, lane(1)),
        release(1_100 * MS, 0, lane(1)),
        press(2_150 * MS, 0, lane(2)),
        release(3_650 * MS, 0, lane(2)),
    ];
    let mut p = Play::new(&chart, &rule, &dev, None, 64, inputs);
    assert!(p.logic.bin_judgments(&chart, &profile));
    for until in (100..=1_500).step_by(100) {
        p.step(until * MS);
    }
    assert_eq!(judgments(&p.stream), [(1, 0, Judgment::Great, Some(500))]);
    assert_eq!(p.bins().bins[1], ch(&[(GR_L, 1)]));
    p.step(2_200 * MS);
    assert_eq!(p.bins().bins[2], ch(&[(BD_L, 1)]));
    p.step(3_500 * MS);
    assert!(p.logic.view().input.lane(lane(2)).held);
    assert_eq!(p.bins().bins[2], ch(&[(BD_L, 1)]));
    p.step(5_000 * MS);
    assert_eq!(p.bins().bins[2], ch(&[(BD_L, 1)]));
    assert_eq!(sum(&totals(&p.bins().bins)), 2);
}

#[test]
fn no_count_is_lost_and_every_buffer_is_current() {
    let (chart, all) = offset_taps(130);
    let chart = with_length(chart);
    let profile = ChartProfile::of(&chart, &[]);
    let rule = rules::tapestry();
    let dev = device(&[0]);
    let mut p = Play::new(&chart, &rule, &dev, None, 1, all);
    assert!(p.logic.bin_judgments(&chart, &profile));

    p.step(tap_time(9) + 50 * MS);
    let first = p.bins();
    assert_eq!(sum(&totals(&first.bins)), 10);
    for _ in 0..3 {
        p.logic.advance_to(TimeUs(tap_time(9) + 50 * MS));
        let again = p.bins();
        assert_eq!(again.bins, first.bins);
        assert_eq!(again.revision, first.revision);
    }

    p.step(tap_time(129) + 200 * MS);
    assert!(p.side.dropped() > 0, "the effect queue never filled");
    let full = p.bins();
    assert_eq!(sum(&totals(&full.bins)), 130);
    assert_eq!(full.bins[1], ch(&[(PG, 9), (GR_L, 1)]));
    assert_eq!(sum(&full.bins[13]), 10);
    assert_eq!(*p.logic.view().judge_bins, full);
}

fn bms(taps: &[(u8, i64)], extra: &str) -> String {
    let channel = |l: u8| match l {
        0 => "16",
        1 => "11",
        2 => "12",
        3 => "13",
        4 => "14",
        5 => "15",
        6 => "18",
        _ => "19",
    };
    let mut lines = String::from("#PLAYER 1\n#BPM 120\n#WAV01 a.wav\n");
    lines.push_str(extra);
    for &(l, ms) in taps {
        assert_eq!(ms % 20, 0);
        let slot = usize::try_from(ms / 20).unwrap();
        let (measure, at) = (slot / 100, slot % 100);
        let mut data = vec!["00"; 100];
        data[at] = "01";
        lines.push_str(&format!("#{measure:03}{}:{}\n", channel(l), data.concat()));
    }
    lines
}

fn load(text: &str, speed: Speed) -> bms_parser::Loaded {
    let dir = tempfile::tempdir().unwrap();
    let opts = bms_parser::LoadOptions {
        speed,
        ..bms_parser::LoadOptions::default()
    };
    bms_parser::load_bms(text.as_bytes(), dir.path(), &opts).unwrap()
}

fn autoplay(chart: &Chart) -> Vec<PhysicalInputEvent> {
    let mut v = Vec::new();
    for l in Lane::all() {
        for n in &chart.lanes[l.index()] {
            if matches!(n.kind, NoteKind::Tap) {
                v.push(press(n.time.0, 0, l));
                v.push(release(n.time.0 + 10 * MS, 0, l));
            }
        }
    }
    v
}

fn played_bins(chart: &Chart, profile: &ChartProfile, until: i64) -> JudgeBins {
    let rule = rules::tapestry();
    let dev = device(&[0]);
    let mut p = Play::new(chart, &rule, &dev, None, 1_024, autoplay(chart));
    assert!(p.logic.bin_judgments(chart, profile));
    p.step(until);
    p.bins()
}

#[test]
fn a_notes_bin_is_its_head_rows_1x_second_at_any_speed() {
    let text = bms(&[(1, 500), (2, 1_000), (3, 1_960)], "");
    let fast = load(&text, Speed::from_twentieths(30).unwrap());
    let n = fast.chart.lanes[2][0];
    assert_eq!(n.time, TimeUs(666_666));
    let bins = played_bins(&fast.chart, &fast.profile, 5_000 * MS);
    assert_eq!(bins.bins[0], ch(&[(PG, 1)]), "{:?}", &bins.bins[..4]);
    assert_eq!(bins.bins[1], ch(&[(PG, 2)]));

    let extra = "#STOP01 48\n#00009:00000000000000000000000000000000000000000000000000010000000000000000000000000000000000000000000000\n#00103:F0\n";
    let taps = [
        (1, 500),
        (2, 1_000),
        (3, 1_500),
        (4, 2_000),
        (5, 3_000),
        (6, 3_900),
    ];
    let text = bms(&taps, extra);
    let normal = load(&text, Speed::NORMAL);
    let expected: Vec<usize> = Lane::all()
        .flat_map(|l| normal.chart.lanes[l.index()].iter())
        .map(|n| usize::try_from(n.time.0 / 1_000_000).unwrap())
        .collect();
    let mut want = [[0_u32; JUDGE_CHANNELS]; 6];
    for &s in &expected {
        want[s][PG] += 1;
    }
    assert!(expected.iter().any(|&s| s >= 3), "{expected:?}");
    for speed in [
        Speed::NORMAL,
        Speed::from_twentieths(30).unwrap(),
        Speed::from_twentieths(10).unwrap(),
    ] {
        let loaded = load(&text, speed);
        let bins = played_bins(&loaded.chart, &loaded.profile, 20_000 * MS);
        assert_eq!(&bins.bins[..6], &want, "at {}/20", speed.twentieths());
    }
}

#[test]
fn widened_bins_hold_their_seconds_judgments_summed() {
    for (last, used, bin) in [(511, 257, 255), (512, 257, 256), (1_024, 342, 341)] {
        let chart = with_length(
            ChartBuilder::new(150_000)
                .tap(lane(1), TimeUs(last * 1_000 * MS))
                .build()
                .unwrap(),
        );
        let profile = ChartProfile::of(&chart, &[]);
        assert_eq!(profile.bins().len(), used, "{last} s");
        let bins = played_bins(&chart, &profile, (last + 1) * 1_000 * MS);
        assert_eq!(bins.bins[bin], ch(&[(PG, 1)]), "{last} s");
        assert_eq!(sum(&totals(&bins.bins)), 1);
    }
    let chart = with_length(
        ChartBuilder::new(150_000)
            .tap(lane(1), TimeUs(510_000 * MS))
            .tap(lane(2), TimeUs(511_000 * MS))
            .build()
            .unwrap(),
    );
    let profile = ChartProfile::of(&chart, &[]);
    assert_eq!(profile.bin_seconds(), 2);
    let bins = played_bins(&chart, &profile, 512_000 * MS);
    assert_eq!(bins.bins[255], ch(&[(PG, 2)]));
}

fn permuted() -> (Chart, ChartProfile, Chart) {
    let chart = with_length(
        ChartBuilder::new(150_000)
            .tap(lane(1), TimeUs(1_200 * MS))
            .tap(lane(1), TimeUs(3_400 * MS))
            .tap(lane(2), TimeUs(2_500 * MS))
            .tap(lane(3), TimeUs(4_600 * MS))
            .build()
            .unwrap(),
    );
    let profile = ChartProfile::of(&chart, &[]);
    let mut swapped = chart.clone();
    swapped.lanes.swap(1, 2);
    swapped.validate_presentation_links().unwrap();
    (chart, profile, swapped)
}

#[test]
fn a_permuted_or_moved_note_counts_in_its_own_rows_bin() {
    let (_, profile, swapped) = permuted();
    let bins = played_bins(&swapped, &profile, 6_000 * MS);
    for (s, n) in [(1, 1), (2, 1), (3, 1), (4, 1)] {
        assert_eq!(bins.bins[s], ch(&[(PG, n)]), "second {s}");
    }
    let rule = rules::tapestry();
    let dev = device(&[0]);
    let mut p = Play::new(
        &swapped,
        &rule,
        &dev,
        None,
        64,
        vec![
            press(2_500 * MS, 0, lane(1)),
            release(2_510 * MS, 0, lane(1)),
        ],
    );
    assert!(p.logic.bin_judgments(&swapped, &profile));
    p.step(2_600 * MS);
    assert_eq!(p.bins().bins[2], ch(&[(PG, 1)]));
    assert_eq!(p.bins().bins[1], ch(&[(PR_L, 1)]));

    let mut moved = swapped.clone();
    let target = moved.lanes[1][0];
    let note = &mut moved.lanes[3][0];
    note.time = target.time;
    note.pos = target.pos;
    note.anchors = target.anchors;
    moved.validate_presentation_links().unwrap();
    let bins = played_bins(&moved, &profile, 6_000 * MS);
    assert_eq!(bins.bins[2], ch(&[(PG, 2)]));
    assert_eq!(bins.bins[4], [0; JUDGE_CHANNELS]);
}

fn retimed(chart: &Chart, points: Vec<TimelinePoint>) -> Chart {
    let t = &chart.timeline;
    let mut c = chart.clone();
    c.timeline = ChartTimeline::new(
        points,
        t.bar_ids().to_vec(),
        t.meta().initial,
        t.meta().speed,
    )
    .unwrap();
    c
}

#[test]
fn rebuilt_rows_leave_the_bins_unavailable() {
    let (chart, profile, _) = permuted();
    let points = chart.timeline.points().to_vec();
    let mut same = points.clone();
    let last = same.len() - 1;
    same[last].pos.0 += 1;
    let mut same_count = retimed(&chart, same);
    let head = same_count.lanes[3][0].anchors.head;
    assert_eq!(head.index(), last);
    same_count.lanes[3][0].pos.0 += 1;
    same_count.validate_presentation_links().unwrap();
    let mut more = points;
    let extra = TimelinePoint {
        at: TimeUs(more[last].at.0 + 1),
        pos: more[last].pos,
        tempo: more[last].tempo,
    };
    more.push(extra);
    let added = retimed(&chart, more);
    for c in [&same_count, &added] {
        let rule = rules::tapestry();
        let dev = device(&[0]);
        let mut p = Play::new(c, &rule, &dev, None, 64, autoplay(c));
        assert!(!p.logic.bin_judgments(c, &profile));
        p.step(6_000 * MS);
        let bins = p.bins();
        assert!(!bins.available);
        assert_eq!(totals(&bins.bins), [0; JUDGE_CHANNELS]);
        assert_eq!(p.logic.view().tally.counts.perfect, 4);
    }
    let preview = ChartProfile::preview(&chart, &[], &bms_model::PreviewInputs::default());
    let rule = rules::tapestry();
    let dev = device(&[0]);
    let (mut logic, _) = Logic::new(
        &chart,
        &rule,
        &dev,
        &InputStart::default(),
        vec![source_queue(4).1],
        LogicConfig {
            judge: eval::JudgeAssist::Off,
            ln_mode: bms_model::LnMode::Ln,
            inputs: 16,
            effects: 16,
        },
        Vec::new(),
    )
    .unwrap();
    assert!(!logic.bin_judgments(&chart, &preview));
}

fn result_totals(
    stream: &[JudgeEvent],
    chart: &Chart,
    section: Option<(TimeUs, TimeUs)>,
    coverage: Coverage,
) -> Channels {
    let basis = ResultBasis::of(chart, bms_model::LnMode::Ln, section, false);
    let mut tl = Timelines::EMPTY;
    tl.fill(stream, chart, basis.timeline, coverage);
    totals(tl.used())
}

#[test]
fn the_plays_last_bins_and_the_results_timelines_agree_in_totals() {
    let rule = rules::tapestry();
    let dev = device(&[0]);
    let chart = t2_chart();
    let profile = ChartProfile::of(&chart, &[]);
    let mut p = Play::new(&chart, &rule, &dev, None, 1_024, t2_inputs(1, 1));
    assert!(p.logic.bin_judgments(&chart, &profile));
    p.step(6_000 * MS);
    let play = totals(&p.logic.view().judge_bins.bins);
    assert_eq!(
        play,
        result_totals(&p.stream, &chart, None, Coverage::Recorded)
    );
    assert_eq!(play[GR_E], 2, "the LN's GREAT is early");

    let mut p = Play::new(&chart, &rule, &dev, None, 1_024, t2_inputs(1, 1));
    assert!(p.logic.bin_judgments(&chart, &profile));
    p.step(3_500 * MS);
    let play = totals(&p.logic.view().judge_bins.bins);
    assert_eq!(sum(&play), 26);
    assert_eq!(
        play,
        result_totals(
            &p.stream,
            &chart,
            None,
            Coverage::EndedMidway(TimeUs(3_500 * MS))
        )
    );

    let section = eval::Section {
        start: TimeUs(2_000 * MS),
        end: TimeUs(3_000 * MS),
        lead_in: TimeUs(1_000 * MS),
        initial_gauges: rule.gauges.iter().map(|g| g.start).collect(),
    };
    let mut p = Play::new(&chart, &rule, &dev, Some(&section), 1_024, t2_inputs(1, 1));
    assert!(p.logic.bin_judgments(&chart, &profile));
    p.step(6_000 * MS);
    let play = totals(&p.logic.view().judge_bins.bins);
    assert_eq!(sum(&play), 23);
    assert_eq!(
        play,
        result_totals(
            &p.stream,
            &chart,
            Some((section.start, section.end)),
            Coverage::Recorded
        )
    );
    assert_eq!(p.logic.view().judge_bins.bins[1], [0; JUDGE_CHANNELS]);
}

#[test]
fn at_1_5x_the_plays_last_bins_and_the_results_timelines_agree_in_totals() {
    let rule = rules::tapestry();
    let dev = device(&[0]);
    let mut taps: Vec<(u8, i64)> = vec![(1, 1_200), (2, 1_500), (3, 1_800)];
    for i in 0..23_i64 {
        taps.push((u8::try_from(i % 7).unwrap() + 1, 2_000 + 40 * i));
    }
    taps.push((5, 3_500));
    let mut ln = vec!["00"; 100];
    (ln[60], ln[90]) = ("01", "01");
    let extra = format!("#LNTYPE 1\n#00154:{}\n", ln.concat());
    let fast = load(&bms(&taps, &extra), Speed::from_twentieths(30).unwrap());
    let longs = fast.chart.lanes.iter().flatten();
    let longs = longs.filter(|n| matches!(n.kind, NoteKind::Long { .. }));
    assert_eq!(longs.count(), 1);
    let at = |ms: i64| ms * MS * 2 / 3;
    let mut inputs: Vec<PhysicalInputEvent> = t2_inputs(3, 2)
        .into_iter()
        .filter(|e| e.received != TimeUs(at(3_225)) && e.received != TimeUs(at(3_680)))
        .collect();
    inputs.push(press(at(3_240), 0, lane(4)));
    inputs.push(release(at(3_620), 0, lane(4)));
    assert_eq!(inputs.len(), 16);
    inputs.sort_by_key(|e| e.received);
    let mut p = Play::new(&fast.chart, &rule, &dev, None, 1_024, inputs);
    assert!(p.logic.bin_judgments(&fast.chart, &fast.profile));
    p.step(6_000 * MS);
    let play = totals(&p.logic.view().judge_bins.bins);
    assert_eq!(sum(&play), 28);
    assert_eq!(
        play,
        result_totals(&p.stream, &fast.chart, None, Coverage::Recorded)
    );
    assert_eq!(play[GR_E], 1, "the long note's GREAT is early");
    assert_eq!(play[GR_L], 0);
}

fn assisted_load(text: &str, assist: bms_model::AssistOptions) -> game::Loaded {
    assisted_load_kept(text, assist).1
}

fn assisted_load_kept(
    text: &str,
    assist: bms_model::AssistOptions,
) -> (tempfile::TempDir, game::Loaded) {
    let dir = tempfile::tempdir().unwrap();
    let root = game::DataRoot::new(dir.path().to_owned());
    let path = dir.path().join("chart.bms");
    std::fs::write(&path, text).unwrap();
    let settings = game::Settings {
        device: game::DeviceSettings::default(),
        player: game::PlayerSettings::default(),
    };
    let parts = game::Parts {
        assist,
        ..game::Parts::unsaved(&settings.player)
    };
    let config = game::SessionConfig {
        lead_in: TimeUs(1_000 * MS),
        step: TimeUs(MS),
        start: TimeUs(0),
        effects: 4_096,
        seed: 3,
        speed: Speed::NORMAL,
        app_version: "0.0.0-test".to_owned(),
        provenance: replay::BuildProvenance::Development,
        receive: replay::ReceiveMethod::Scripted,
        autoplay: None,
    };
    let loaded = game::Loaded::load(root, settings, &path, config, parts).unwrap();
    (dir, loaded)
}

#[test]
fn an_assisted_chart_has_its_own_profile_and_both_graphs_count_it() {
    let text = bms(
        &[(1, 0), (2, 2_000), (3, 4_400), (5, 7_000)],
        "#STOP01 96\n#LNTYPE 1\n#00103:F0\n#00209:0001\n#00351:0101\n#003D2:0001\n",
    );
    let plain = assisted_load(&text, bms_model::AssistOptions::NONE);
    let stopped = plain.profile().speeds().to_vec();
    assert!(stopped.iter().any(|r| r.tempo.is_none()), "the STOP's rows");
    let on = |set: fn(&mut bms_model::AssistOptions)| {
        let mut o = bms_model::AssistOptions::NONE;
        set(&mut o);
        o
    };
    let count =
        |profile: &ChartProfile, k: usize| -> u32 { profile.seconds().iter().map(|s| s[k]).sum() };
    assert!(count(plain.profile(), bms_model::KEY_LONG_HEAD) > 0);
    assert!(count(plain.profile(), bms_model::MINE) > 0);
    for (name, options) in [
        ("constant", on(|o| o.constant = true)),
        ("legacy_note", on(|o| o.legacy_note = true)),
        ("no_mine", on(|o| o.no_mine = true)),
    ] {
        let loaded = assisted_load(&text, options);
        let (chart, profile) = (loaded.chart(), loaded.profile());
        assert_eq!(
            profile.row_identity(),
            Some(bms_model::RowIdentity::of(&chart.timeline)),
            "{name}"
        );
        match name {
            "constant" => assert!(profile.speeds().iter().all(|r| r.tempo.is_some())),
            "legacy_note" => {
                assert_eq!(count(profile, bms_model::KEY_LONG_HEAD), 0);
                assert_eq!(profile.speeds().to_vec(), stopped, "the STOP is kept");
            }
            _ => {
                assert_eq!(count(profile, bms_model::MINE), 0);
                assert_eq!(profile.speeds().to_vec(), stopped, "the STOP is kept");
            }
        }
        let rule = rules::tapestry();
        let dev = device(&[0]);
        let mut p = Play::new(chart, &rule, &dev, None, 1_024, autoplay(chart));
        assert!(p.logic.bin_judgments(chart, profile), "{name}");
        p.step(20_000 * MS);
        let play = totals(&p.logic.view().judge_bins.bins);
        assert!(sum(&play) > 0, "{name}");
        assert_eq!(
            play,
            result_totals(&p.stream, chart, None, Coverage::Recorded),
            "{name}"
        );
    }
}

fn at_123(objects: &str) -> String {
    format!("#PLAYER 1\n#BPM 123\n#WAV01 a.wav\n{objects}")
}

fn assist(set: fn(&mut bms_model::AssistOptions)) -> bms_model::AssistOptions {
    let mut o = bms_model::AssistOptions::NONE;
    set(&mut o);
    o
}

fn bins_available(loaded: &game::Loaded) -> bool {
    let (chart, profile) = (loaded.chart(), loaded.profile());
    let rule = rules::tapestry();
    let dev = device(&[0]);
    let mut p = Play::new(chart, &rule, &dev, None, 1_024, autoplay(chart));
    p.logic.bin_judgments(chart, profile)
}

#[test]
fn a_stop_between_two_microseconds_stays_in_the_assisted_profile() {
    let text =
        at_123("#STOP01 96\n#LNTYPE 1\n#00111:01\n#00152:0101\n#00209:01\n#00311:01\n#003D3:01\n");
    let plain = assisted_load(&text, bms_model::AssistOptions::NONE);
    let stopped = plain.profile().speeds().to_vec();
    assert!(stopped.iter().any(|r| r.tempo.is_none()), "the STOP's rows");
    for (name, options) in [
        ("legacy_note", assist(|o| o.legacy_note = true)),
        ("no_mine", assist(|o| o.no_mine = true)),
    ] {
        let loaded = assisted_load(&text, options);
        assert_eq!(loaded.profile().speeds().to_vec(), stopped, "{name}");
        assert!(bins_available(&loaded), "{name}");
    }
}

#[test]
fn a_practice_speed_under_constant_keeps_the_1x_bins() {
    let text = at_123("#00111:01\n#00203:96\n#00211:01\n#00311:0101\n#00411:01\n");
    let (_dir, mut loaded) = assisted_load_kept(&text, assist(|o| o.constant = true));
    let (row_bins, seconds) = (
        loaded.profile().row_bins().to_vec(),
        loaded.profile().seconds().to_vec(),
    );
    assert!(bins_available(&loaded));
    loaded
        .set_speed(Speed::from_twentieths(30).unwrap())
        .unwrap();
    assert!(bins_available(&loaded));
    assert_eq!(loaded.profile().row_bins(), row_bins);
    assert_eq!(loaded.profile().seconds(), seconds);
}

#[test]
fn constant_rebuilds_the_profile_for_a_tempo_change_too_small_to_scroll() {
    let text = at_123("#BPM01 123.000000000000000001\n#00008:01\n#00111:01\n#00211:01\n");
    let loaded = assisted_load(&text, assist(|o| o.constant = true));
    assert!(bins_available(&loaded));
}
