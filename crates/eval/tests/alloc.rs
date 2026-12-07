//! After construction, the evaluator allocates nothing while inputs are
//! pushed and the watermark advances.
//!
//! A counting global allocator counts allocations made on threads that opted
//! in (a thread-local flag), so the test harness's own threads do not
//! disturb the count. This file holds a single test for the same reason.
//! Profiles and the positive control: design.md "Scope of No Allocation".
//! It also prints the evaluator time per input, an indicator only.

#![expect(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    clippy::disallowed_macros,
    reason = "the test prints an indicator timing; purity applies to the library"
)]

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use bms_model::{ChartBuilder, NoteKind, SoundId, TimeUs};
use common::{MS, device, lane, press, release};
use eval::{
    AxisBinding, ControlId, Evaluator, InputKind, InputStart, JudgeEventKind, PhysicalInputEvent,
    PushError, ScratchSettings, Section, SourceId,
};
use rules::Judgment;

struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
}

fn note() {
    if TRACK.try_with(Cell::get).unwrap_or(false) {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
    }
}

// SAFETY: delegates to `System`; only adds a counter, which never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const AXIS: ControlId = ControlId(0x1_0030);

#[test]
fn advance_does_not_allocate() {
    const NOTES: i64 = 2_000;
    // Notes every 50 ms over lanes 1-7, so one lane's notes are 350 ms
    // apart. Every 4th is a 200 ms LN, every 8th released 150 ms early (a
    // GREAT), the others 80 ms early (PERFECT). Every 10th has a held mine
    // on the scratch lane, held by its button, and every 10th after the
    // 5th one held by the scratch axis, turned for 3 ms and released by its
    // deadline 100 ms later. Some taps get an empty POOR press 250 ms
    // early. Every note has a sound.
    let mut builder = ChartBuilder::new(150_000).sound("k.wav");
    let mut inputs = Vec::new();
    let mut expected_empty_poor = 0;
    let mut axis_value = 0;
    for i in 0..NOTES {
        let n = u8::try_from(i % 7).unwrap() + 1;
        let t = 1_000 * MS + i * 50 * MS;
        if i % 4 == 0 {
            builder = builder.long(lane(n), TimeUs(t), TimeUs(t + 200 * MS));
            inputs.push(press(t, 0, n));
            let held = if i % 8 == 0 { 50 } else { 120 };
            inputs.push(release(t + held * MS, 0, n));
        } else {
            builder = builder.tap(lane(n), TimeUs(t));
            inputs.push(press(t, 0, n));
            inputs.push(release(t + 20 * MS, 0, n));
        }
        // The previous note on this lane is a tap released long before.
        if i % 6 == 3 && i >= 7 && (i - 7) % 4 != 0 {
            inputs.push(press(t - 250 * MS, 0, n));
            inputs.push(release(t - 240 * MS, 0, n));
            expected_empty_poor += 1;
        }
        if i % 5 == 0 {
            builder = builder.mine(lane(0), TimeUs(t + 10 * MS), 2);
        }
        if i % 10 == 0 {
            inputs.push(press(t, 0, 0));
            inputs.push(release(t + 30 * MS, 0, 0));
        }
        if i % 10 == 5 {
            for k in 0..3 {
                axis_value = (axis_value + 1) % 256;
                inputs.push(PhysicalInputEvent {
                    received: TimeUs(t + k * MS),
                    source: SourceId(0),
                    kind: InputKind::Control {
                        control: AXIS,
                        value: axis_value,
                    },
                });
            }
        }
    }
    inputs.sort_by_key(|e| e.received);
    let mut chart = builder.build().unwrap();
    for note in chart.lanes.iter_mut().flatten() {
        if !matches!(note.kind, NoteKind::Mine { .. }) {
            note.sound = Some(SoundId(0));
        }
    }
    let preset = rules::tapestry();
    let mut dev = device(&[0]);
    dev.sources[0].axes.push(AxisBinding {
        control: AXIS,
        lane: lane(0),
        scratch: ScratchSettings {
            mode: eval::AxisMode::Absolute { wrap: 256 },
            ..ScratchSettings::DEFAULT
        },
    });
    let end = 1_000 * MS + NOTES * 50 * MS + 1_000 * MS;
    let mut ev = Evaluator::new(
        &chart,
        &preset,
        bms_model::LnMode::Ln,
        &dev,
        &InputStart::default(),
        None,
        64,
    )
    .unwrap();
    let bound = ev.max_events(inputs.len());
    let mut out = Vec::with_capacity(bound);
    let capacity = out.capacity();
    // A second evaluator whose ring a burst fills to capacity.
    const BURST: usize = 4;
    let mut burst = Evaluator::new(
        &chart,
        &preset,
        bms_model::LnMode::Ln,
        &dev,
        &InputStart::default(),
        None,
        BURST,
    )
    .unwrap();
    let mut burst_out = Vec::with_capacity(burst.max_events(BURST + 1));
    // A third evaluating the section [21 s, 51 s) with a 2 s lead-in, over
    // the same inputs: they feed only conversion before 19 s, the lead-in
    // press at 20.95 s is ignored (lane 1's first target is 350 ms later),
    // and the long note from 50.8 s to 51 s is cut.
    let section = Section {
        start: TimeUs(21_000 * MS),
        end: TimeUs(51_000 * MS),
        lead_in: TimeUs(2_000 * MS),
        initial_gauges: preset.gauges.iter().map(|g| g.start).collect(),
    };
    let mut sec = Evaluator::new(
        &chart,
        &preset,
        bms_model::LnMode::Ln,
        &dev,
        &InputStart::default(),
        Some(&section),
        64,
    )
    .unwrap();
    let mut sec_out = Vec::with_capacity(sec.max_events(inputs.len()));
    let sec_capacity = sec_out.capacity();
    // A fourth under beatoraja-style's gauges (HARD's damage bands, the
    // increase limit, the default #TOTAL from the note count) plus one that
    // scales damage by #TOTAL and the note count and fails below 2 %, over
    // the same inputs.
    let mut gauged = rules::beatoraja_style();
    let mut scaled = gauged.gauges[3].clone();
    scaled.id = "scaled".to_owned();
    // Ranks are distinct; beatoraja-style's run 0 to 5.
    scaled.lamp = 6;
    scaled.kind = rules::GaugeKind::Survival {
        fails_below: rules::GaugeValue(2 * rules::GaugeValue::PERCENT),
    };
    scaled.correction = rules::TotalCorrection::ScaleDamage;
    gauged.gauges.push(scaled);
    let mut gev = Evaluator::new(
        &chart,
        &gauged,
        bms_model::LnMode::Ln,
        &dev,
        &InputStart::default(),
        None,
        64,
    )
    .unwrap();
    let mut gauged_out = Vec::with_capacity(gev.max_events(inputs.len()));
    let gauged_capacity = gauged_out.capacity();
    // A sixth under LR2-style (combo priority, the 1 s
    // empty POOR range, tied LN-end edges, damage-corrected gauges failing
    // below 2 %) at #RANK 0, whose windows are interpolated, over the same
    // inputs.
    let lr2 = rules::lr2_style();
    let mut lr2_chart = chart.clone();
    lr2_chart.meta.judgment_headers = vec![bms_model::JudgmentHeader {
        name: bms_model::JudgmentHeaderName::Rank,
        value: bms_model::HeaderValue::integer(0),
    }];
    let mut lev = Evaluator::new(
        &lr2_chart,
        &lr2,
        bms_model::LnMode::Ln,
        &dev,
        &InputStart::default(),
        None,
        64,
    )
    .unwrap();
    let mut lr2_out = Vec::with_capacity(lev.max_events(inputs.len()));
    let lr2_capacity = lr2_out.capacity();
    // A seventh and an eighth under beatoraja-style in CN and HCN (each
    // long note's end judged on both sides, HCN ticks every 200 ms of a
    // body, the scratch's ends by its axis or button), over the same
    // inputs.
    let charge = rules::beatoraja_style();
    let charged = |mode| {
        Evaluator::new(
            &chart,
            &charge,
            mode,
            &dev,
            &InputStart::default(),
            None,
            64,
        )
        .unwrap()
    };
    let (mut cn, mut hcn) = (
        charged(bms_model::LnMode::Cn),
        charged(bms_model::LnMode::Hcn),
    );
    let mut cn_out = Vec::with_capacity(cn.max_events(inputs.len()));
    let mut hcn_out = Vec::with_capacity(hcn.max_events(inputs.len()));
    let charge_capacity = (cn_out.capacity(), hcn_out.capacity());
    // A fifth under beatoraja-style's combo priority, on a dense lane:
    // key 1 has a note every 100 ms, and every other note is pressed
    // 170 ms late. At its absent rank (75 %: GOOD ±112.5 ms), the press is
    // past that note's GOOD edge, so it takes the next one (70 ms late,
    // GOOD) and the note it passes is POOR at the press.
    const DENSE: i64 = 200;
    let mut dense_builder = ChartBuilder::new(150_000);
    let mut dense_inputs = Vec::new();
    for i in 0..DENSE {
        let t = 1_000 * MS + i * 100 * MS;
        dense_builder = dense_builder.tap(lane(1), TimeUs(t));
        if i % 2 == 0 {
            dense_inputs.push(press(t + 170 * MS, 0, 1));
            dense_inputs.push(release(t + 180 * MS, 0, 1));
        }
    }
    let dense_chart = dense_builder.build().unwrap();
    let style = rules::beatoraja_style();
    let dense_dev = device(&[0]);
    let mut dense = Evaluator::new(
        &dense_chart,
        &style,
        bms_model::LnMode::Ln,
        &dense_dev,
        &InputStart::default(),
        None,
        64,
    )
    .unwrap();
    let mut dense_out = Vec::with_capacity(dense.max_events(dense_inputs.len()));
    let dense_capacity = dense_out.capacity();

    TRACK.with(|t| t.set(true));
    // The count works: an allocation that escapes is counted in any profile.
    drop(std::hint::black_box(vec![1u8; 8]));
    assert_eq!(ALLOCS.swap(0, Ordering::Relaxed), 1);
    let started = Instant::now();
    let mut next = 0;
    let mut w = 0;
    while w <= end {
        // What the merge would hand over at this watermark.
        while next < inputs.len() && inputs[next].received.0 <= w {
            ev.push_input(inputs[next]).unwrap();
            sec.push_input(inputs[next]).unwrap();
            gev.push_input(inputs[next]).unwrap();
            lev.push_input(inputs[next]).unwrap();
            cn.push_input(inputs[next]).unwrap();
            hcn.push_input(inputs[next]).unwrap();
            next += 1;
        }
        ev.advance_to(TimeUs(w), &mut out).unwrap();
        sec.advance_to(TimeUs(w), &mut sec_out).unwrap();
        gev.advance_to(TimeUs(w), &mut gauged_out).unwrap();
        lev.advance_to(TimeUs(w), &mut lr2_out).unwrap();
        cn.advance_to(TimeUs(w), &mut cn_out).unwrap();
        hcn.advance_to(TimeUs(w), &mut hcn_out).unwrap();
        w += MS;
    }
    let elapsed = started.elapsed();
    let mut next = 0;
    let dense_end = dense.final_deadline().0;
    let mut w = 0;
    while w <= dense_end {
        while next < dense_inputs.len() && dense_inputs[next].received.0 <= w {
            dense.push_input(dense_inputs[next]).unwrap();
            next += 1;
        }
        dense.advance_to(TimeUs(w), &mut dense_out).unwrap();
        w += MS;
    }
    // Fill the ring to capacity: one more is refused, not allocated.
    for e in &inputs[..BURST] {
        burst.push_input(*e).unwrap();
    }
    let refused = burst.push_input(inputs[BURST]);
    burst
        .advance_to(TimeUs(inputs[BURST].received.0 - 1), &mut burst_out)
        .unwrap();
    let after_drain = burst.push_input(inputs[BURST]);
    TRACK.with(|t| t.set(false));

    let allocations = ALLOCS.load(Ordering::Relaxed);
    let count = |f: fn(&JudgeEventKind) -> bool| out.iter().filter(|e| f(&e.kind)).count();
    assert_eq!(
        count(|k| matches!(
            k,
            JudgeEventKind::Judged {
                judgment: Judgment::Perfect,
                ..
            }
        )),
        1_750
    );
    assert_eq!(ev.tally().counts.great, 250);
    assert_eq!(count(|k| matches!(k, JudgeEventKind::LnHeld { .. })), 500);
    assert_eq!(
        count(|k| matches!(k, JudgeEventKind::LnHoldEnded { .. })),
        500
    );
    assert_eq!(count(|k| matches!(k, JudgeEventKind::MineHit { .. })), 400);
    assert!(expected_empty_poor > 0);
    assert_eq!(
        count(|k| matches!(k, JudgeEventKind::EmptyPoor { .. })),
        expected_empty_poor
    );
    assert_eq!(
        count(|k| matches!(k, JudgeEventKind::PlaySound { .. })),
        2_000 + expected_empty_poor
    );
    assert!(matches!(
        out.last().map(|e| e.kind),
        Some(JudgeEventKind::SongEnd)
    ));
    assert!(out.len() <= bound);
    assert_eq!(out.capacity(), capacity);
    assert_eq!(refused, Err(PushError::Full));
    assert_eq!(after_drain, Ok(()));
    assert!(!burst_out.is_empty());
    // Notes 400 to 999, without the cut long note 996.
    let sec_judged = sec_out
        .iter()
        .filter(|e| matches!(e.kind, JudgeEventKind::Judged { .. }))
        .count();
    assert_eq!(sec_judged, 599);
    assert!(sec.is_complete());
    assert_eq!(sec_out.capacity(), sec_capacity);
    // The held mines failed every survival gauge; their references, which
    // take every step, kept moving.
    assert!(gev.is_complete());
    assert_eq!(gauged_out.capacity(), gauged_capacity);
    assert!(lev.is_complete());
    assert_eq!(lr2_out.capacity(), lr2_capacity);
    assert!(lev.tally().counts.perfect > 0 && lev.tally().empty_poor > 0);
    // Each long note's end is a judgment of its own; HCN's bodies tick.
    let ends = |out: &[eval::JudgeEvent]| {
        out.iter()
            .filter(|e| matches!(e.kind, JudgeEventKind::Judged { end: true, .. }))
            .count()
    };
    assert!(cn.is_complete() && hcn.is_complete());
    assert_eq!((ends(&cn_out), ends(&hcn_out)), (500, 500));
    assert!(
        hcn_out
            .iter()
            .any(|e| matches!(e.kind, JudgeEventKind::HcnTick { .. }))
    );
    assert_eq!((cn_out.capacity(), hcn_out.capacity()), charge_capacity);
    let gauges = gev.gauges();
    assert_eq!(gauges.len(), 7);
    assert!(gauges[3..].iter().all(|g| g.failed_at.is_some()));
    // Every pressed note GOOD, every note it passed POOR at its press.
    let passed = dense_out
        .iter()
        .filter(|e| {
            e.origin.is_some()
                && matches!(
                    e.kind,
                    JudgeEventKind::Judged {
                        judgment: Judgment::Poor,
                        ..
                    }
                )
        })
        .count();
    assert_eq!(passed, 100);
    assert_eq!(dense.tally().counts.good, 100);
    assert!(dense.is_complete());
    assert_eq!(dense_out.capacity(), dense_capacity);
    assert_eq!(allocations, 0);
    let per_input = elapsed.as_nanos() / u128::try_from(inputs.len()).unwrap();
    println!(
        "indicator: {} inputs and {} watermark steps in {elapsed:?}, {per_input} ns per input (steps included)",
        inputs.len(),
        end / MS + 1
    );
}
