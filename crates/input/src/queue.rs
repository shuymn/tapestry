#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use bms_model::TimeUs;
use eval::{PhysicalInputEvent, Published};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overflow;

#[derive(Debug)]
struct Shared {
    received_up_to: AtomicI64,
    closed: AtomicBool,
    overflowed: AtomicBool,
}

#[derive(Debug)]
pub struct SourceWriter {
    queue: rtrb::Producer<PhysicalInputEvent>,
    shared: Arc<Shared>,
}

#[derive(Debug)]
pub struct SourceReader {
    queue: rtrb::Consumer<PhysicalInputEvent>,
    shared: Arc<Shared>,
}

#[must_use]
pub fn source_queue(capacity: usize) -> (SourceWriter, SourceReader) {
    let (producer, consumer) = rtrb::RingBuffer::new(capacity);
    let shared = Arc::new(Shared {
        received_up_to: AtomicI64::new(i64::MIN),
        closed: AtomicBool::new(false),
        overflowed: AtomicBool::new(false),
    });
    (
        SourceWriter {
            queue: producer,
            shared: Arc::clone(&shared),
        },
        SourceReader {
            queue: consumer,
            shared,
        },
    )
}

impl SourceWriter {
    pub fn push(&mut self, ev: PhysicalInputEvent) -> Result<(), Overflow> {
        self.queue.push(ev).map_err(|_| {
            self.shared.overflowed.store(true, Ordering::Release);
            Overflow
        })
    }

    pub fn publish(&self, received_up_to: TimeUs) {
        self.shared
            .received_up_to
            .fetch_max(received_up_to.0, Ordering::Release);
    }

    pub fn close(&self, final_watermark: TimeUs) {
        self.publish(final_watermark);
        self.shared.closed.store(true, Ordering::Release);
    }
}

impl SourceReader {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    #[must_use]
    pub fn published(&self) -> Published {
        let closed = self.shared.closed.load(Ordering::Acquire);
        let at = TimeUs(self.shared.received_up_to.load(Ordering::Acquire));
        if closed {
            Published::closed(at)
        } else {
            Published::open(at)
        }
    }

    pub fn pop(&mut self) -> Option<PhysicalInputEvent> {
        self.queue.pop().ok()
    }

    #[must_use]
    pub fn overflowed(&self) -> bool {
        self.shared.overflowed.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use bms_model::TimeUs;
    use eval::{ControlId, InputKind, PhysicalInputEvent, Published, SourceId};

    use super::source_queue;

    fn ev(at: i64) -> PhysicalInputEvent {
        PhysicalInputEvent {
            received: TimeUs(at),
            source: SourceId(0),
            kind: InputKind::Control {
                control: ControlId(1),
                value: 1,
            },
        }
    }

    #[test]
    fn publication_never_moves_back() {
        let (w, r) = source_queue(1);
        assert_eq!(r.published(), Published::open(TimeUs(i64::MIN)));
        w.publish(TimeUs(-1));
        assert_eq!(r.published(), Published::open(TimeUs(-1)));
        w.publish(TimeUs(-5));
        assert_eq!(r.published(), Published::open(TimeUs(-1)));
    }

    #[test]
    fn closed_source_keeps_its_queued_events() {
        let (mut w, mut r) = source_queue(4);
        w.push(ev(10)).unwrap();
        w.push(ev(12)).unwrap();
        w.close(TimeUs(12));
        assert_eq!(r.published(), Published::closed(TimeUs(12)));
        assert_eq!(r.pop(), Some(ev(10)));
        assert_eq!(r.pop(), Some(ev(12)));
        assert_eq!(r.pop(), None);
        assert!(!r.overflowed());
    }
}
