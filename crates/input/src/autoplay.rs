#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{Chart, LANE_COUNT, Lane, Note, NoteKind, TimeUs};
use eval::{ControlId, InputKind, PhysicalInputEvent, SourceId, SourceProfile};

use crate::InputAdapter;
use crate::gate::{DeviceId, Packet};
use crate::sources::{DeviceKind, SourceSet};

// Raw Input names devices by handle, which is never this value.
pub const AUTOPLAY_DEVICE: DeviceId = DeviceId(u64::MAX);

const TAP_HOLD: TimeUs = TimeUs(80_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a note's time is too large for its key to be pressed and released")]
pub struct TimeOverflow;

fn bound(profile: &SourceProfile, lane: Lane) -> Option<ControlId> {
    profile
        .bindings
        .iter()
        .find(|b| b.lane == lane)
        .map(|b| b.control)
}

fn pressed(chart: &Chart, lane: Lane) -> impl Iterator<Item = &Note> {
    chart
        .lanes
        .get(lane.index())
        .into_iter()
        .flatten()
        .filter(|n| !matches!(n.kind, NoteKind::Mine { .. }))
}

#[must_use]
pub fn autoplay_count(chart: &Chart, profile: &SourceProfile) -> usize {
    Lane::all()
        .filter(|&lane| bound(profile, lane).is_some())
        .map(|lane| pressed(chart, lane).count().saturating_mul(2))
        .fold(0, usize::saturating_add)
}

struct LaneEvents<'c> {
    control: ControlId,
    notes: &'c [Note],
    next: usize,
    release: Option<TimeUs>,
}

impl LaneEvents<'_> {
    fn take(&mut self) -> Result<Option<(TimeUs, i32)>, TimeOverflow> {
        if let Some(at) = self.release.take() {
            return Ok(Some((at, 0)));
        }
        while let Some(note) = self.notes.get(self.next) {
            let i = self.next;
            self.next += 1;
            let release = match note.kind {
                NoteKind::Mine { .. } => continue,
                NoteKind::Long { end, .. } => end,
                NoteKind::Tap => {
                    let held = i128::from(note.time.0) + i128::from(TAP_HOLD.0);
                    let release = self
                        .notes
                        .get(i + 1)
                        .map_or(held, |next| held.min(i128::from(next.time.0)));
                    TimeUs(i64::try_from(release).map_err(|_| TimeOverflow)?)
                }
            };
            self.release = Some(release);
            return Ok(Some((note.time, 1)));
        }
        Ok(None)
    }
}

pub fn autoplay(
    chart: &Chart,
    profile: &SourceProfile,
) -> Result<Vec<PhysicalInputEvent>, TimeOverflow> {
    let mut events = Vec::with_capacity(autoplay_count(chart, profile));
    let mut lanes: [Option<LaneEvents<'_>>; LANE_COUNT] = std::array::from_fn(|_| None);
    let mut heads: [Option<(TimeUs, i32)>; LANE_COUNT] = [None; LANE_COUNT];
    for ((lane, slot), head) in Lane::all().zip(&mut lanes).zip(&mut heads) {
        let Some(control) = bound(profile, lane) else {
            continue;
        };
        let mut l = LaneEvents {
            control,
            notes: chart.lanes.get(lane.index()).map_or(&[], Vec::as_slice),
            next: 0,
            release: None,
        };
        *head = l.take()?;
        *slot = Some(l);
    }
    loop {
        let mut earliest: Option<(usize, TimeUs)> = None;
        for (i, head) in heads.iter().enumerate() {
            if let Some((at, _)) = *head
                && earliest.is_none_or(|(_, e)| at < e)
            {
                earliest = Some((i, at));
            }
        }
        let Some((i, _)) = earliest else {
            return Ok(events);
        };
        let (Some(head), Some(Some(lane))) = (heads.get_mut(i), lanes.get_mut(i)) else {
            return Ok(events);
        };
        let Some((at, value)) = head.take() else {
            return Ok(events);
        };
        events.push(PhysicalInputEvent {
            received: at.checked_add(profile.input_offset).ok_or(TimeOverflow)?,
            source: SourceId(0),
            kind: InputKind::Control {
                control: lane.control,
                value,
            },
        });
        *head = lane.take()?;
    }
}

#[derive(Debug)]
pub struct AutoplayInput {
    events: Vec<PhysicalInputEvent>,
    next: usize,
    #[cfg(test)]
    before_push: Option<BeforePush>,
}

#[cfg(test)]
struct BeforePush(Box<dyn FnMut() + Send>);

#[cfg(test)]
impl std::fmt::Debug for BeforePush {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BeforePush")
    }
}

impl AutoplayInput {
    #[must_use]
    pub const fn new(events: Vec<PhysicalInputEvent>) -> Self {
        Self {
            events,
            next: 0,
            #[cfg(test)]
            before_push: None,
        }
    }

    pub fn restart(&mut self, sources: &mut SourceSet, recorded: Vec<ControlId>) {
        self.next = 0;
        sources.disconnect(AUTOPLAY_DEVICE);
        sources.connect(AUTOPLAY_DEVICE, DeviceKind::Keyboard);
        sources.set_recorded(AUTOPLAY_DEVICE, recorded);
    }

    #[must_use]
    pub const fn fed(&self) -> usize {
        self.next
    }

    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.next >= self.events.len()
    }
}

impl InputAdapter for AutoplayInput {
    fn poll(&mut self, now: TimeUs, sources: &mut SourceSet) {
        while let Some(&PhysicalInputEvent { received: at, .. }) = self.events.get(self.next)
            && at <= now
        {
            if !sources.begin_batch(at) {
                break;
            }
            while let Some(ev) = self.events.get(self.next)
                && ev.received == at
            {
                self.next += 1;
                #[cfg(test)]
                if let Some(look) = &mut self.before_push {
                    (look.0)();
                }
                if let InputKind::Control { control, value } = ev.kind {
                    sources.packet(&Packet {
                        device: AUTOPLAY_DEVICE,
                        control,
                        value,
                        background: false,
                    });
                }
            }
        }
        sources.end_batch(now);
    }
}

#[cfg(test)]
mod tests {
    use bms_model::{Chart, ChartBuilder, Lane, NoteKind, TimeUs};
    use eval::{Binding, ControlId, InputKind, PhysicalInputEvent, SourceId, SourceProfile};

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use super::{
        AUTOPLAY_DEVICE, AutoplayInput, BeforePush, TimeOverflow, autoplay, autoplay_count,
    };
    use crate::{DeviceId, DeviceKind, InputAdapter, SourceConfig, SourceReader, SourceSet};

    const MS: i64 = 1_000;

    fn lane(n: u8) -> Lane {
        Lane::new(n).unwrap()
    }

    fn control(l: Lane) -> ControlId {
        ControlId(0x100 + u32::try_from(l.index()).unwrap())
    }

    fn profile(offset: i64) -> SourceProfile {
        SourceProfile {
            input_offset: TimeUs(offset),
            bindings: Lane::all()
                .map(|l| Binding {
                    control: control(l),
                    lane: l,
                })
                .collect(),
            axes: Vec::new(),
        }
    }

    fn chart() -> Chart {
        let mut b = ChartBuilder::new(150_000);
        for t in [1_000, 1_030] {
            for l in [1, 2, 5] {
                b = b.tap(lane(l), TimeUs(t * MS));
            }
        }
        b.long(lane(0), TimeUs(1_000 * MS), TimeUs(1_200 * MS))
            .tap(lane(0), TimeUs(1_300 * MS))
            .mine(lane(3), TimeUs(1_500 * MS), 5)
            .tap(lane(7), TimeUs(2_000 * MS))
            .build()
            .unwrap()
    }

    fn set_config() -> SourceConfig {
        SourceConfig {
            max_devices: 4,
            max_sources: 4,
            max_held: 8,
            queue_capacity: 64,
            max_arrivals: 2,
        }
    }

    fn set() -> SourceSet {
        SourceSet::new(set_config()).unwrap()
    }

    fn opened(feeder: &mut AutoplayInput, set: &mut SourceSet) -> SourceReader {
        feeder.restart(set, Lane::all().map(control).collect());
        set.open_recording(TimeUs(-1_000 * MS));
        set.take_readers().pop().unwrap()
    }

    fn sorted_reference(chart: &Chart, p: &SourceProfile) -> Vec<PhysicalInputEvent> {
        let mut events = Vec::new();
        for l in Lane::all() {
            let notes = &chart.lanes[l.index()];
            for (i, n) in notes.iter().enumerate() {
                let release = match n.kind {
                    NoteKind::Mine { .. } => continue,
                    NoteKind::Long { end, .. } => end,
                    NoteKind::Tap => notes.get(i + 1).map_or(TimeUs(n.time.0 + 80 * MS), |next| {
                        TimeUs((n.time.0 + 80 * MS).min(next.time.0))
                    }),
                };
                for (at, value) in [(n.time, 1), (release, 0)] {
                    events.push(PhysicalInputEvent {
                        received: TimeUs(at.0 + p.input_offset.0),
                        source: SourceId(0),
                        kind: InputKind::Control {
                            control: control(l),
                            value,
                        },
                    });
                }
            }
        }
        events.sort_by_key(|e| e.received);
        events
    }

    #[test]
    fn autoplay_merges_the_lanes_in_time_and_lane_order() {
        let chart = chart();
        let p = profile(2 * MS);
        let events = autoplay(&chart, &p).unwrap();
        assert_eq!(events, sorted_reference(&chart, &p));
        assert_eq!(autoplay_count(&chart, &p), 2 * 9);
        assert_eq!(events.capacity(), events.len());
        let mut unbound = p.clone();
        unbound.bindings.retain(|b| b.lane != lane(1));
        let events = autoplay(&chart, &unbound).unwrap();
        assert_eq!(autoplay_count(&chart, &unbound), 2 * 7);
        assert_eq!(events.len(), 2 * 7);
        assert_eq!(events.capacity(), events.len());
    }

    #[test]
    fn autoplay_refuses_times_out_of_range() {
        let chart = ChartBuilder::new(150_000)
            .tap(lane(1), TimeUs(1_000 * MS))
            .build()
            .unwrap();
        assert_eq!(autoplay(&chart, &profile(i64::MAX)), Err(TimeOverflow));
        let mut late = chart.clone();
        late.lanes[1][0].time = TimeUs(i64::MAX - 10);
        assert_eq!(autoplay(&late, &profile(0)), Err(TimeOverflow));
        assert_eq!(autoplay(&chart, &profile(-5 * MS)).unwrap().len(), 2);
    }

    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % n
        }
    }

    struct Consumer {
        reader: SourceReader,
        expected: Vec<PhysicalInputEvent>,
        seen: Vec<PhysicalInputEvent>,
        watermark: TimeUs,
        between_pushes: usize,
    }

    impl Consumer {
        fn look(&mut self) {
            let published = self.reader.published().received_up_to;
            assert!(published >= self.watermark, "the watermark moved back");
            while let Some(ev) = self.reader.pop() {
                assert!(
                    ev.received > self.watermark,
                    "{ev:?} below {:?}",
                    self.watermark
                );
                self.seen.push(ev);
            }
            self.watermark = published;
            let due = self
                .expected
                .iter()
                .filter(|e| e.received <= published)
                .count();
            assert!(
                self.seen.len() >= due,
                "{} popped, {due} at or below {published:?}",
                self.seen.len()
            );
        }
    }

    #[test]
    fn autoplay_input_pushes_each_event_before_publishing_past_it() {
        let chart = chart();
        let events = autoplay(&chart, &profile(0)).unwrap();
        for seed in 0..64 {
            let mut rng = Lcg(seed);
            let mut feeder = AutoplayInput::new(events.clone());
            let mut set = set();
            let reader = opened(&mut feeder, &mut set);
            let consumer = Arc::new(Mutex::new(Consumer {
                reader,
                expected: events.clone(),
                seen: Vec::new(),
                watermark: TimeUs(i64::MIN),
                between_pushes: 0,
            }));
            let between = Arc::clone(&consumer);
            feeder.before_push = Some(BeforePush(Box::new(move || {
                let mut c = between.lock().unwrap();
                c.between_pushes += 1;
                c.look();
            })));
            let mut now = TimeUs(-1_000 * MS);
            while now.0 < 2_200 * MS {
                now.0 += match rng.below(10) {
                    0 => 50 * MS,
                    1..=3 => 1 + i64::try_from(rng.below(3 * 1_000)).unwrap(),
                    _ => MS,
                };
                feeder.poll(now, &mut set);
                consumer.lock().unwrap().look();
            }
            let consumer = consumer.lock().unwrap();
            assert_eq!(consumer.between_pushes, events.len(), "seed {seed}");
            assert_eq!(consumer.seen, events, "seed {seed}");
        }
    }

    #[test]
    fn a_concurrent_consumer_never_sees_the_watermark_ahead_of_the_queue() {
        let mut b = ChartBuilder::new(150_000);
        for i in 0..2_000_i64 {
            for l in 0..4 {
                let l = u8::try_from(1 + (i + l) % 7).unwrap();
                b = b.tap(lane(l), TimeUs(i * 3 * MS));
            }
        }
        let events = autoplay(&b.build().unwrap(), &profile(0)).unwrap();
        let mut feeder = AutoplayInput::new(events.clone());
        let mut set = SourceSet::new(SourceConfig {
            queue_capacity: events.len(),
            ..set_config()
        })
        .unwrap();
        let mut reader = opened(&mut feeder, &mut set);
        let expected = events.clone();
        let ready = Arc::new(std::sync::Barrier::new(2));
        let go = Arc::clone(&ready);
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        let consumer = std::thread::spawn(move || {
            go.wait();
            let (mut seen, mut due) = (0, 0);
            loop {
                let last = finished.load(Ordering::Acquire);
                let watermark = reader.published().received_up_to;
                while expected.get(due).is_some_and(|e| e.received <= watermark) {
                    due += 1;
                }
                while reader.pop().is_some() {
                    seen += 1;
                }
                assert!(
                    seen >= due,
                    "{seen} popped, {due} at or below {watermark:?}"
                );
                if last {
                    return seen;
                }
            }
        });
        ready.wait();
        let mut rng = Lcg(7);
        let mut now = TimeUs(-1_000 * MS);
        while now.0 < 6_100 * MS {
            now.0 += 1 + i64::try_from(rng.below(2 * MS as u64)).unwrap();
            feeder.poll(now, &mut set);
            for _ in 0..rng.below(2_000) {
                std::hint::spin_loop();
            }
        }
        done.store(true, Ordering::Release);
        assert_eq!(consumer.join().unwrap(), events.len());
        assert!(feeder.is_done());
    }

    #[test]
    fn autoplay_input_publishes_when_idle() {
        let mut feeder = AutoplayInput::new(autoplay(&chart(), &profile(0)).unwrap());
        let mut set = set();
        let reader = opened(&mut feeder, &mut set);
        for (now, published) in [(-999_000, -999_001), (-1, -2), (999_999, 999_998)] {
            feeder.poll(TimeUs(now), &mut set);
            assert_eq!(reader.published().received_up_to, TimeUs(published));
            assert_eq!(feeder.fed(), 0);
        }
        feeder.poll(TimeUs(3_000 * MS), &mut set);
        assert!(feeder.is_done());
        for now in [3_000_001, 3_000_002, 9_000_000] {
            feeder.poll(TimeUs(now), &mut set);
            assert_eq!(reader.published().received_up_to, TimeUs(now - 1));
        }
    }

    #[test]
    fn autoplay_restart_replays_from_start_on_a_released_source() {
        let events = autoplay(&chart(), &profile(0)).unwrap();
        let mut feeder = AutoplayInput::new(events.clone());
        let mut set = set();
        let _first = opened(&mut feeder, &mut set);
        feeder.poll(TimeUs(1_120 * MS), &mut set);
        set.close_recording();
        assert!(!feeder.is_done());
        let held = set.open_recording(TimeUs(0)).held;
        assert_eq!(held, [(SourceId(0), control(lane(0)), 1)]);
        set.close_recording();
        feeder.restart(&mut set, Lane::all().map(control).collect());
        let start = set.open_recording(TimeUs(-1_000 * MS));
        assert!(start.held.is_empty(), "{:?}", start.held);
        let mut reader = set.take_readers().pop().unwrap();
        feeder.poll(TimeUs(3_000 * MS), &mut set);
        let mut replayed = Vec::new();
        while let Some(ev) = reader.pop() {
            replayed.push(ev);
        }
        assert_eq!(replayed, events);
    }

    #[test]
    fn autoplay_input_stops_after_the_focus_latch() {
        let mut feeder = AutoplayInput::new(autoplay(&chart(), &profile(0)).unwrap());
        let mut set = set();
        let mut reader = opened(&mut feeder, &mut set);
        feeder.poll(TimeUs(1_010 * MS), &mut set);
        let fed = feeder.fed();
        assert!(fed > 0);
        let published = reader.published();
        while reader.pop().is_some() {}
        set.gate().latch();
        feeder.poll(TimeUs(2_100 * MS), &mut set);
        assert_eq!(feeder.fed(), fed);
        assert_eq!(reader.pop(), None);
        assert_eq!(reader.published(), published);
        assert!(set.gate().is_tripped());
    }

    #[test]
    fn the_feeder_presses_only_the_generated_keyboard() {
        let mut feeder = AutoplayInput::new(autoplay(&chart(), &profile(0)).unwrap());
        let mut set = set();
        set.connect(DeviceId(1), DeviceKind::Keyboard);
        set.set_recorded(DeviceId(1), Lane::all().map(control).collect());
        feeder.restart(&mut set, Lane::all().map(control).collect());
        feeder.poll(TimeUs(1_010 * MS), &mut set);
        let start = set.open_recording(TimeUs(1_010 * MS));
        let devices: Vec<_> = set.participants().map(|(d, _)| d).collect();
        let held_by = |d: DeviceId| {
            let i = devices.iter().position(|&x| x == d).unwrap();
            start
                .held
                .iter()
                .filter(|h| h.0 == SourceId(u16::try_from(i).unwrap()))
                .count()
        };
        assert_eq!(held_by(AUTOPLAY_DEVICE), 4);
        assert_eq!(held_by(DeviceId(1)), 0);
    }
}
