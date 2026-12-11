//! Dropping the Windows input thread's handle. One test per process: Raw
//! Input has one keyboard registration per process.

#![cfg(windows)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use input::{Capture, InputThread, Phase, QpcClock, SourceConfig, SourceSet, Waker};

struct DropFlag(Arc<AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[test]
fn dropping_the_input_thread_waits_for_it() {
    let sources = SourceSet::new(SourceConfig {
        max_devices: 9,
        max_sources: 3,
        max_held: 7,
        queue_capacity: 32,
        max_arrivals: 5,
    })
    .unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let dropped = Arc::new(AtomicBool::new(false));
    let flag = DropFlag(Arc::clone(&dropped));
    let mut blocked = false;
    let waker = Waker::new().unwrap();
    let thread = InputThread::spawn(
        QpcClock::start(),
        sources,
        Capture::new(),
        &waker,
        move |_, _| {
            let _keep = &flag;
            if !blocked {
                blocked = true;
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            }
            Phase::Tail
        },
    )
    .unwrap();
    entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let released = Arc::new(AtomicBool::new(false));
    let releaser = {
        let released = Arc::clone(&released);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            released.store(true, Ordering::Release);
            release_tx.send(()).unwrap();
        })
    };
    drop(thread);
    assert!(released.load(Ordering::Acquire));
    assert!(dropped.load(Ordering::Acquire));
    releaser.join().unwrap();
}
