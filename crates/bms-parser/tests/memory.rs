use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use bms_model::{Speed, TimelineId, TimelinePoint};
use bms_parser::{Limits, LoadError, LoadOptions, Loaded, load_bms};

struct Peak;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static WATCH: Cell<[(usize, bool); 2]> = const { Cell::new([(0, false); 2]) };
}

fn watch(size: usize) {
    let _ = WATCH.try_with(|w| {
        let mut list = w.get();
        for (watched, seen) in &mut list {
            if *watched != 0 && *watched == size {
                *seen = true;
            }
        }
        w.set(list);
    });
}

// SAFETY: delegates to `System`; only adds counters, which never allocate.
unsafe impl GlobalAlloc for Peak {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(live, Ordering::Relaxed);
        watch(layout.size());
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        watch(new_size);
        // SAFETY: same contract as the caller's.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            if new_size >= layout.size() {
                let live = LIVE.fetch_add(new_size - layout.size(), Ordering::Relaxed) + new_size
                    - layout.size();
                // The old and new blocks may both be live while copying.
                PEAK.fetch_max(live + layout.size(), Ordering::Relaxed);
            } else {
                LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        p
    }
}

#[global_allocator]
static GLOBAL: Peak = Peak;

fn stop_heavy(stops: usize, taps: bool) -> String {
    let mut text = String::from("#BPM 1000\n#WAV01 a.wav\n#STOP01 1\n");
    let per = 600;
    let measures = stops.div_ceil(per);
    for m in 1..=measures {
        let n = per.min(stops - (m - 1) * per);
        let pairs = "01".repeat(n);
        text.push_str(&format!("#{m:03}09:{pairs}\n"));
        if taps {
            text.push_str(&format!("#{m:03}11:{pairs}\n"));
        }
    }
    text.push_str(&format!("#{:03}12:01\n", measures + 1));
    text
}

fn measured(text: &str, speed: Speed) -> (Loaded, usize, usize) {
    let dir = tempfile::tempdir().unwrap();
    let opts = LoadOptions {
        speed,
        ..LoadOptions::default()
    };
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let loaded = load_bms(text.as_bytes(), dir.path(), &opts).unwrap();
    let peak = PEAK.load(Ordering::Relaxed) - base;
    let retained = LIVE.load(Ordering::Relaxed) - base;
    (loaded, peak, retained)
}

#[test]
fn the_timeline_is_held_at_its_counted_size() {
    let text = stop_heavy(2_000, true);
    for speed in [Speed::NORMAL, Speed::SLOWEST] {
        let (loaded, ..) = measured(&text, speed);
        let t = &loaded.chart.timeline;
        assert_eq!(t.points().len(), 1 + 2 * 2_000 + 1);
        assert_eq!(size_of_val(t.points()), 192_096);
        assert_eq!(size_of_val(t.bar_ids()), 24);
    }
}

#[test]
fn a_chart_past_the_row_limit_is_refused_before_its_rows_are_allocated() {
    let text = stop_heavy(20_000, false);
    let rows = 1 + 2 * 20_000 + 1;
    let load = |limit: usize| {
        WATCH.with(|w| {
            w.set([
                (rows * size_of::<TimelinePoint>(), false),
                (rows * size_of::<bms_model::TimeUs>(), false),
            ]);
        });
        let dir = tempfile::tempdir().unwrap();
        let opts = LoadOptions {
            speed: Speed::SLOWEST,
            limits: Limits {
                max_timeline_points: limit,
                ..Limits::default()
            },
            ..LoadOptions::default()
        };
        let result = load_bms(text.as_bytes(), dir.path(), &opts).map(|_| ());
        let seen = WATCH.with(|w| w.get().map(|(_, seen)| seen));
        (result, seen)
    };
    assert_eq!(load(rows), (Ok(()), [true, true]));
    let (refused, seen) = load(rows - 1);
    assert!(
        matches!(refused, Err(LoadError::TimelineLimit { .. })),
        "{refused:?}"
    );
    assert_eq!(seen, [false, false]);
}

fn id(n: usize) -> String {
    const DIGITS: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    String::from_utf8(vec![DIGITS[n / 36], DIGITS[n % 36]]).unwrap()
}

fn denominator_limit() -> String {
    let mut text = String::from("#BPM 77777777\n#WAV01 a.wav\n");
    for m in 0..=807 {
        let id = id(m + 1);
        text.push_str(&format!(
            "#BPM{id} {}\n#{m:03}08:{id}\n",
            99_999_999 - 2 * m
        ));
    }
    text.push_str("#80711:01\n");
    let line = "01".repeat(2_500);
    for m in 808..=999 {
        text.push_str(&format!("#{m:03}11:{line}\n"));
    }
    text
}

const CHART_CEILING: usize = 426_140_582;

#[test]
#[ignore = "a measurement: run in release with --ignored --nocapture"]
fn measure_load_peaks() {
    let mut combined_max = 0;
    for (name, text) in [
        ("F17b 50,000 STOPs and taps", stop_heavy(50_000, true)),
        (
            "F17b 499,999 STOPs, near the row cap",
            stop_heavy(499_999, false),
        ),
        ("F17e at the time's denominator limit", denominator_limit()),
    ] {
        for speed in [Speed::NORMAL, Speed::SLOWEST] {
            let (loaded, peak, retained) = measured(&text, speed);
            let t = &loaded.chart.timeline;
            let rows = t.points().len();
            let bars = t.bar_ids().len();
            let notes: usize = loaded.chart.lanes.iter().map(Vec::len).sum();
            println!(
                "{name} at {}/20: {rows} rows, {bars} bars, {notes} notes; \
                 rows {} B, bar rows {} B, mapped scratch {} B; \
                 load peak {peak} B, retained {retained} B",
                speed.twentieths(),
                size_of_val(t.points()),
                size_of_val(t.bar_ids()),
                if speed == Speed::NORMAL { 0 } else { rows * 8 },
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let at = |speed| LoadOptions {
            speed,
            ..LoadOptions::default()
        };
        let base = LIVE.load(Ordering::Relaxed);
        PEAK.store(base, Ordering::Relaxed);
        let normal = load_bms(text.as_bytes(), dir.path(), &at(Speed::NORMAL)).unwrap();
        let mapped = load_bms(text.as_bytes(), dir.path(), &at(Speed::SLOWEST)).unwrap();
        let peak = PEAK.load(Ordering::Relaxed) - base;
        let retained = LIVE.load(Ordering::Relaxed) - base;
        println!(
            "{name}, 1x retained and 50 % loaded beside it: peak {peak} B, retained {retained} B"
        );
        combined_max = combined_max.max(peak);
        drop((normal, mapped));
    }
    println!(
        "combined max {combined_max} B, ceiling {} B",
        combined_max + combined_max / 4
    );
    assert!(
        combined_max <= CHART_CEILING,
        "{combined_max} > {CHART_CEILING}"
    );
    println!(
        "sizes: TimelinePoint {} B, TimelineId {} B, Note {} B, Chart {} B",
        size_of::<TimelinePoint>(),
        size_of::<TimelineId>(),
        size_of::<bms_model::Note>(),
        size_of::<bms_model::Chart>()
    );
}
