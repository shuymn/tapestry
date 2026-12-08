use bms_model::{
    ChartBuilder, ChartProfile, ChartSummary, HeaderValue, JudgmentHeader, JudgmentHeaderName,
    Lane, MAIN_HISTOGRAM_LIMIT, Tempo, TimeUs, main_tempo,
};

use super::{ChartInfoView, GaugeTotal};

const SECOND: i64 = 1_000_000;

fn lane(i: u8) -> Lane {
    Lane::new(i).unwrap()
}

fn taps(taps: &[u32]) -> ChartBuilder {
    let mut b = ChartBuilder::new(150_000);
    for (s, &n) in taps.iter().enumerate() {
        let s = i64::try_from(s).unwrap();
        for j in 0..i64::from(n) {
            let key = lane(1 + u8::try_from(j % 7).unwrap());
            b = b.tap(key, TimeUs(s * SECOND + (j / 7) * 100));
        }
    }
    b
}

fn total(units: i128) -> JudgmentHeader {
    JudgmentHeader {
        name: JudgmentHeaderName::Total,
        value: HeaderValue::Decimal(units),
    }
}

fn view(b: ChartBuilder, headers: &[JudgmentHeader]) -> ChartInfoView {
    let mut chart = b.build().unwrap();
    chart.meta.length = ChartSummary::of(&chart).length;
    let main = main_tempo(&chart, |_| true, MAIN_HISTOGRAM_LIMIT).ok();
    ChartInfoView::of(&ChartProfile::of(&chart, &[]), headers, main)
}

fn densities(v: &ChartInfoView) -> (i32, i32, i32, i32) {
    (
        v.density_end,
        v.density_end_hundredths,
        v.density_average,
        v.density_average_hundredths,
    )
}

const ONE: i128 = HeaderValue::ONE;

#[test]
fn a_base_chart() {
    let v = view(taps(&[5, 13, 11, 10]), &[total(200 * ONE)]);
    assert_eq!(v.density_peak, 13);
    assert_eq!(densities(&v), (10, 50, 9, 75));
    assert_eq!(v.total, 200);
    assert_eq!(v.main_bpm, Some(150));
}

#[test]
fn the_average_floor_is_an_integer_division() {
    let v = view(taps(&[10, 0, 8, 1]), &[]);
    assert_eq!((v.density_average, v.density_average_hundredths), (3, 80));
}

#[test]
fn hundredths_are_exact() {
    let mut seconds = vec![4; 16];
    seconds.extend([6, 6, 6, 5]);
    let v = view(taps(&seconds), &[]);
    assert_eq!((v.density_average, v.density_average_hundredths), (4, 35));
}

#[test]
fn mines_are_not_notes() {
    let b = taps(&[4, 2])
        .mine(lane(5), TimeUs(500_000), 1)
        .mine(lane(6), TimeUs(500_000), 1)
        .mine(lane(7), TimeUs(500_000), 1);
    let v = view(b, &[]);
    assert_eq!(v.density_peak, 4);
    assert_eq!((v.density_average, v.density_average_hundredths), (2, 0));
}

#[test]
fn long_bodies_count() {
    let b = taps(&[3]).long(lane(7), TimeUs(500_000), TimeUs(2_500_000));
    let v = view(b, &[]);
    assert_eq!(v.density_peak, 4);
    assert_eq!((v.density_average, v.density_average_hundredths), (1, 50));
}

#[test]
fn the_end_window_is_the_best_one() {
    let v = view(
        taps(&[1, 1, 1, 1, 1, 1, 1, 10, 10, 10, 10, 10]),
        &[total(100 * ONE)],
    );
    assert_eq!((v.density_end, v.density_end_hundredths), (10, 0));
}

#[test]
fn the_border_uses_the_whole_default_total() {
    let v = view(taps(&[213, 1, 50, 50, 31]), &[]);
    assert_eq!(v.total, 263);
    assert_eq!((v.density_end, v.density_end_hundredths), (33, 0));
    assert_eq!(GaugeTotal::of(&[], 345).border_start(345), 214);
    assert_eq!(
        GaugeTotal::of(&[total(263 * ONE)], 345).border_start(345),
        213
    );
}

#[test]
fn the_border_uses_the_exact_default_total() {
    let v = view(taps(&[3_312, 1, 600]), &[]);
    assert_eq!(v.total, 652);
    assert_eq!((v.density_end, v.density_end_hundredths), (300, 50));
    let thousandths = total(652_166 * (ONE / 1_000));
    assert_eq!(
        GaugeTotal::of(&[thousandths], 3_913).border_start(3_913),
        3_312
    );
}

#[test]
fn the_border_uses_the_declared_total_exactly() {
    let precise = total(1_111_115 * (ONE / 10_000));
    let v = view(taps(&[0, 0, 10]), &[precise]);
    assert_eq!(v.total, 111);
    assert_eq!((v.density_end, v.density_end_hundredths), (10, 0));
    let thousandths = total(111_111 * (ONE / 1_000));
    assert_eq!(GaugeTotal::of(&[thousandths], 10).border_start(10), 0);
}

#[test]
fn counts_by_kind() {
    let mut b = taps(&[20]);
    for k in 0..4 {
        b = b.tap(Lane::SCRATCH, TimeUs(1_000_000 + k * 10_000));
    }
    b = b.long(Lane::SCRATCH, TimeUs(1_100_000), TimeUs(1_200_000));
    for k in 0..3 {
        b = b.long(lane(1 + k), TimeUs(2_000_000), TimeUs(2_100_000));
    }
    b = b
        .mine(lane(5), TimeUs(2_000_000), 1)
        .mine(lane(6), TimeUs(2_000_000), 1);
    let v = view(b, &[]);
    assert_eq!(
        (v.key_taps, v.key_longs, v.scratch_taps, v.scratch_longs),
        (20, 3, 4, 1)
    );
    assert_eq!(v.total, 260);
}

#[test]
fn main_in_whole_bpm() {
    let mut b = ChartBuilder::new(150_000).bpm(TimeUs(10_000_000), 180_500);
    for k in 0..10 {
        b = b.tap(lane(1), TimeUs(100_000 + k * 100_000));
    }
    for k in 0..30 {
        b = b.tap(lane(1), TimeUs(10_100_000 + k * 100_000));
    }
    assert_eq!(view(b, &[]).main_bpm, Some(180));
}

#[test]
fn a_declared_total_is_exact() {
    let header = [total(1_111_115 * (ONE / 10_000))];
    assert_eq!(GaugeTotal::of(&header, 10).whole(), 111);
    assert_eq!(GaugeTotal::of(&[total(0)], 28), GaugeTotal::of(&[], 28));
    assert_eq!(GaugeTotal::of(&[total(0)], 28).whole(), 260);
    assert_eq!(GaugeTotal::of(&[total(50 * ONE)], 10).border_start(10), -10);
    assert_eq!(GaugeTotal::of(&[total(30 * ONE)], 10).border_start(10), -23);
    assert_eq!(GaugeTotal::of(&[total(100 * ONE)], 10).border_start(10), 0);
}

#[test]
fn mines_count_down_the_border() {
    let b = taps(&[4, 2])
        .mine(lane(5), TimeUs(500_000), 1)
        .mine(lane(6), TimeUs(500_000), 1)
        .mine(lane(7), TimeUs(500_000), 1);
    let v = view(b, &[total(600 * ONE)]);
    assert_eq!((v.density_end, v.density_end_hundredths), (3, 0));
}

#[test]
fn the_default_total_is_exact() {
    let v = view(taps(&[27_090, 1, 4_200]), &[]);
    assert_eq!(v.total, 745);
    assert_eq!((v.density_end, v.density_end_hundredths), (2_100, 50));
}

#[test]
fn the_default_total_shows_its_exact_whole() {
    assert_eq!(GaugeTotal::of(&[], 4_420).whole(), 663);
    assert_eq!(view(taps(&[4_420]), &[]).total, 663);
    assert_eq!(GaugeTotal::of(&[], 4_419).whole(), 662);
}

#[test]
fn a_declared_total_shows_its_exact_whole() {
    let declared = total(200 * ONE - 10);
    assert_eq!(view(taps(&[10]), &[declared]).total, 199);
}

#[test]
fn main_shows_its_exact_whole() {
    let mut chart = taps(&[3]).build().unwrap();
    chart.meta.length = ChartSummary::of(&chart).length;
    let main = Tempo::from_units(200 * Tempo::UNITS_PER_BPM - 10).unwrap();
    let profile = ChartProfile::of(&chart, &[]);
    let v = ChartInfoView::of(&profile, &[], Some(Some(main)));
    assert_eq!(v.main_bpm, Some(199));
}

#[test]
fn no_weighted_note_shows_main_zero() {
    let mut chart = ChartBuilder::new(150_000)
        .mine(lane(1), TimeUs(100_000), 1)
        .mine(lane(1), TimeUs(200_000), 1)
        .mine(lane(1), TimeUs(300_000), 1)
        .build()
        .unwrap();
    chart.meta.length = ChartSummary::of(&chart).length;
    let main = main_tempo(&chart, |_| true, MAIN_HISTOGRAM_LIMIT).ok();
    assert_eq!(main, Some(None));
    let profile = ChartProfile::of(&chart, &[]);
    assert_eq!(ChartInfoView::of(&profile, &[], main).main_bpm, Some(0));
    assert_eq!(ChartInfoView::of(&profile, &[], None).main_bpm, None);
}
