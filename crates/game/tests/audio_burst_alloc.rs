mod common;
mod counting;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use audio::{AudioEngine, MAX_VOICES, RecordingOutput, SimConfig, SimDevice};
use bms_model::{ChartBuilder, TimeUs};
use common::{MS, PERIOD, RATE, bank, lane};
use game::{AudioWaitError, audio_control, audio_link_at};

#[global_allocator]
static GLOBAL: counting::Counting = counting::Counting;

const PLAYS: usize = 10;

fn burst(keep: bool) -> usize {
    let chart = ChartBuilder::new(150_000)
        .sound("s.wav")
        .tap(lane(1), TimeUs(1_000 * MS))
        .build()
        .unwrap();
    let engine = AudioEngine::new(bank(&chart), &chart.bgm, RATE, PERIOD, MAX_VOICES, 0).unwrap();
    let (mut control, mut worker) = audio_control(engine);
    let mut out = RecordingOutput::new(
        SimDevice::new(SimConfig::steady(RATE, PERIOD, TimeUs(0))),
        0,
    );
    let held = AtomicBool::new(true);
    let stop = AtomicBool::new(false);
    let attempted = AtomicUsize::new(0);
    let returned = AtomicUsize::new(0);
    let (sinks, pending) = thread::scope(|s| {
        let _release = Release {
            held: &held,
            stop: &stop,
        };
        let audio = s.spawn(|| {
            counting::track(true);
            counting::self_check();
            while held.load(Ordering::Acquire) {
                thread::yield_now();
            }
            while !stop.load(Ordering::Acquire) {
                worker.step(&mut out).unwrap();
                thread::yield_now();
            }
            counting::track(false);
            worker
        });
        let game = s.spawn(|| -> Result<_, AudioWaitError> {
            let mut sinks = Vec::with_capacity(PLAYS);
            for play in 0..PLAYS {
                let origin = TimeUs(i64::try_from(play).unwrap() * 10 * MS);
                let (sink, queue) = audio_link_at(4, origin);
                if keep {
                    sinks.push(sink);
                }
                attempted.fetch_add(1, Ordering::AcqRel);
                control.play(origin, queue)?;
                returned.fetch_add(1, Ordering::AcqRel);
            }
            control.ready()?;
            Ok((sinks, control))
        });
        while attempted.load(Ordering::Acquire) < 2 {
            thread::yield_now();
        }
        let bound = Instant::now() + Duration::from_millis(50);
        while returned.load(Ordering::Acquire) < 2 && Instant::now() < bound {
            thread::yield_now();
        }
        let pending = returned.load(Ordering::Acquire) == 1;
        held.store(false, Ordering::Release);
        let game = game.join();
        stop.store(true, Ordering::Release);
        drop(audio.join().unwrap());
        let (sinks, control) = game.unwrap().unwrap();
        drop(control);
        (sinks, pending)
    });
    assert!(
        pending,
        "the second start did not wait for the first switch"
    );
    sinks.iter().filter(|s| s.is_abandoned()).count()
}

struct Release<'a> {
    held: &'a AtomicBool,
    stop: &'a AtomicBool,
}

impl Drop for Release<'_> {
    fn drop(&mut self) {
        self.held.store(false, Ordering::Release);
        self.stop.store(true, Ordering::Release);
    }
}

#[test]
fn a_burst_of_plays_returns_every_queue_without_audio_side_frees() {
    assert_eq!(burst(true), PLAYS);
    assert_eq!(counting::calls(), 0);
    assert_eq!(burst(false), 0);
    assert_eq!(counting::calls(), 0);
}
