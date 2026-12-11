use render::measure::{
    FrameStatistics, OnScreen, OnScreenLatency, Presentation, RELATIVE_ERROR, RefreshLedger,
    Samples, StatsFilter, count_span, display_qpc,
};

const MS_NS: i64 = 1_000_000;

fn stats(present: u32, present_refresh: u32, sync_refresh: u32, sync_qpc: i64) -> FrameStatistics {
    FrameStatistics {
        present_count: present,
        present_refresh_count: present_refresh,
        sync_refresh_count: sync_refresh,
        sync_qpc_time: sync_qpc,
    }
}

#[test]
fn display_time_corrects_refresh_count_gap() {
    let period = 41_652;
    let s = stats(7, 1_000, 1_002, 50_000_000);
    assert_eq!(display_qpc(&s, period), 49_916_696);
    assert_eq!(
        display_qpc(&stats(8, 1_003, 1_003, 50_100_000), period),
        50_100_000
    );
    let mut f = StatsFilter::default();
    assert_eq!(
        f.accept(Some(stats(9, 1_000, 1_004, 1))),
        Some(stats(9, 1_000, 1_004, 1))
    );
    assert_eq!(f.accept(Some(stats(10, 1_000, 1_005, 2))), None);
}

#[test]
fn missing_statistics_give_na_not_a_value() {
    let mut f = StatsFilter::default();
    let first = stats(20, 500, 501, 9_000);
    assert_eq!(f.accept(Some(first)), Some(first));
    assert_eq!(f.accept(Some(stats(20, 502, 503, 9_500))), None);
    assert_eq!(f.accept(None), None);
    assert_eq!(f.accept(Some(stats(30, 0, 0, 0))), None);
    let next = stats(21, 502, 503, 9_900);
    assert_eq!(f.accept(Some(next)), Some(next));

    let mut t = OnScreen::with_capacity(16);
    t.drawn(3, 1_000);
    t.presented(20);
    t.drawn(4, 1_200);
    t.presented(21);
    t.sample(21, 40_000);
    assert_eq!(t.latency(3), OnScreenLatency::Unavailable);
    assert_eq!(t.latency(4), OnScreenLatency::Shown(38_800));
    assert_eq!(t.unavailable(), 1);
    assert_eq!(t.latencies().summary().unwrap().count, 1);
    t.drawn(5, 2_000);
    t.presented(22);
    t.finish();
    assert_eq!(t.latency(5), OnScreenLatency::Unavailable);
    assert_eq!(t.unavailable(), 2);
    assert_eq!(OnScreen::with_capacity(4).latencies().summary(), None);
}

#[test]
fn chord_judgments_drawn_on_different_frames_get_their_own_latency() {
    let mut t = OnScreen::with_capacity(16);
    t.drawn(7, 5_000);
    t.presented(10);
    t.drawn(8, 5_000);
    t.presented(11);
    t.sample(10, 30_000);
    assert_eq!(t.latency(7), OnScreenLatency::Shown(25_000));
    assert_eq!(t.latency(8), OnScreenLatency::Pending);
    t.sample(11, 34_167);
    assert_eq!(t.latency(8), OnScreenLatency::Shown(29_167));
    let s = t.latencies().summary().unwrap();
    assert_eq!((s.count, s.max), (2, 29_167));
    assert_eq!(t.unavailable(), 0);
}

#[test]
fn a_frame_not_presented_passes_its_judgments_to_the_next_presented_one() {
    let mut t = OnScreen::with_capacity(16);
    t.drawn(2, 100);
    t.presented(31);
    t.sample(30, 9_000);
    assert_eq!(t.latency(2), OnScreenLatency::Pending);
    t.sample(31, 9_500);
    assert_eq!(t.latency(2), OnScreenLatency::Shown(9_400));
}

#[test]
fn a_frame_without_a_present_count_is_na_alone() {
    let mut t = OnScreen::with_capacity(16);
    t.drawn(1, 1_000);
    t.presented(40);
    t.drawn(2, 2_000);
    t.presented_unknown();
    t.sample(40, 50_000);
    assert_eq!(t.latency(1), OnScreenLatency::Shown(49_000));
    assert_eq!(t.latency(2), OnScreenLatency::Unavailable);
    assert_eq!(t.unavailable(), 1);
}

#[test]
fn judgments_beyond_the_table_are_na() {
    let mut t = OnScreen::with_capacity(2);
    t.drawn(0, 10);
    t.drawn(1, 20);
    t.drawn(3, 30);
    assert_eq!(t.latency(0), OnScreenLatency::Unavailable);
    assert_eq!(t.latency(1), OnScreenLatency::Unknown);
    assert_eq!(t.latency(3), OnScreenLatency::Pending);
    assert_eq!(t.unavailable(), 2);
}

fn synced(present: u32, present_refresh: u32) -> FrameStatistics {
    stats(
        present,
        present_refresh,
        present_refresh,
        i64::from(present_refresh) * 1_000,
    )
}

const GRID: Option<i64> = Some(1_000);

#[test]
fn refresh_count_deltas_to_lost_refreshes() {
    let mut l = RefreshLedger::default();
    l.accepted(&synced(100, 1_000), GRID);
    l.accepted(&synced(101, 1_003), GRID);
    let c = l.count();
    assert_eq!(
        (c.lost(), c.counted, c.unavailable, c.longest),
        (Some(2), 1, 0, 2)
    );
    l.accepted(&synced(102, 1_004), GRID);
    assert_eq!((l.count().lost(), l.count().counted), (Some(2), 2));

    let mut l = RefreshLedger::default();
    l.accepted(&synced(100, 1_000), GRID);
    l.accepted(&synced(102, 1_001), GRID);
    let c = l.count();
    assert_eq!(
        (c.lost(), c.lost, c.counted, c.unavailable),
        (None, 0, 0, 2)
    );
    l.accepted(&synced(1, 1_005), GRID);
    assert_eq!(l.count().unavailable, 3);
    l.accepted(&synced(2, 1_006), GRID);
    assert_eq!(l.count().lost(), Some(0));
}

#[test]
fn refreshes_count_only_where_applicable() {
    let mut l = RefreshLedger::default();
    l.accepted(&synced(10, 500), GRID);
    l.accepted(&stats(11, 503, 503, 503_200), GRID);
    assert_eq!((l.count().lost(), l.count().unavailable), (None, 1));
    l.accepted(&stats(12, 506, 506, 506_290), GRID);
    assert_eq!(l.count().lost(), Some(2));
    l.accepted(&synced(13, 507), None);
    assert_eq!(l.count().unavailable, 2);

    let p = |sync_interval, tearing| Presentation {
        sync_interval,
        tearing,
    };
    assert!(p(1, false).countable());
    assert!(!p(1, true).countable());
    assert!(!p(0, false).countable());
    assert!(!p(2, false).countable());
}

#[test]
fn lost_refresh_counting_matches_rules() {
    let t = 4 * MS_NS;
    let shown = [0, 4, 16, 20, 24, 28, 32].map(|ms| ms * MS_NS);
    let mut shown = shown.to_vec();
    shown[4] += 600_000;
    shown[5] += 600_000;
    shown[6] += 600_000;
    let c = count_span(&shown, (MS_NS, 30 * MS_NS), t, 1, true).unwrap();
    assert_eq!((c.lost, c.off_grid, c.longest, c.expected), (3, 1, 2, 7));

    assert_eq!(count_span(&shown, (0, 30 * MS_NS), t, 1, true), None);
    assert_eq!(count_span(&shown, (MS_NS, 40 * MS_NS), t, 1, true), None);
    assert_eq!(count_span(&shown, (MS_NS, 30 * MS_NS), t, 1, false), None);

    let shown = [0, 8, 20, 28].map(|ms| ms * MS_NS);
    let c = count_span(&shown, (MS_NS, 25 * MS_NS), t, 2, true).unwrap();
    assert_eq!((c.lost, c.off_grid, c.expected), (1, 0, 3));

    let shown = [0, 6, 10].map(|ms| ms * MS_NS);
    let c = count_span(&shown, (MS_NS, 8 * MS_NS), t, 1, true).unwrap();
    assert_eq!((c.lost, c.off_grid, c.longest), (2, 1, 2));

    let shown = [0, 4, 16].map(|ms| ms * MS_NS);
    let c = count_span(&shown, (MS_NS, 10 * MS_NS), t, 1, true).unwrap();
    assert_eq!(c.lost, 1);
}

#[test]
fn percentiles_cover_the_whole_play() {
    let mut s = Samples::new();
    assert_eq!(s.summary(), None);
    for v in (1..=20_000).rev() {
        s.push(v);
    }
    let x = s.summary().unwrap();
    assert_eq!((x.count, x.max), (20_000, 20_000));
    let near = |got: i64, exact: f64| (got as f64 - exact).abs() <= exact * RELATIVE_ERROR;
    assert!(near(x.p50, 10_000.0), "{}", x.p50);
    assert!(near(x.p99, 19_800.0), "{}", x.p99);

    let mut s = Samples::new();
    for v in [9, 1, 3, 4, 5, 6, 60, 63] {
        s.push(v);
    }
    let x = s.summary().unwrap();
    assert_eq!((x.count, x.p50, x.p99, x.max), (8, 5, 63, 63));
}

#[test]
fn percentiles_keep_negative_and_long_samples() {
    let near = |got: i64, exact: f64| (got as f64 - exact).abs() <= exact.abs() * RELATIVE_ERROR;
    let mut s = Samples::new();
    s.push(-1_000);
    s.push(-9_000);
    let x = s.summary().unwrap();
    assert!(near(x.p50, -9_000.0), "{}", x.p50);
    assert!(near(x.p99, -1_000.0), "{}", x.p99);
    assert_eq!(x.max, -1_000);

    let mut s = Samples::new();
    s.push(100_000_000);
    s.push(20_000_000);
    let x = s.summary().unwrap();
    assert!(near(x.p50, 20_000_000.0), "{}", x.p50);
    assert!(near(x.p99, 100_000_000.0), "{}", x.p99);

    let mut s = Samples::new();
    s.push(-5);
    s.push(200_000_000);
    let x = s.summary().unwrap();
    assert_eq!((x.p50, x.p99, x.max), (-5, 200_000_000, 200_000_000));
}
