#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bms_model::TimeUs;
use eval::{GaugeState, InputFacts, JudgeEvent, JudgeEventKind, NoteFacts, Tally, side_deviation};
use rules::Judgment;

use crate::judge_bins::JudgeBins;
use crate::logic::EventSink;
use crate::policy::GaugeIndex;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayView {
    pub finalized: Option<TimeUs>,
    pub tally: Tally,
    pub gauges: Vec<GaugeState>,
    pub notes: NoteFacts,
    pub input: InputFacts,
    pub complete: bool,
    pub playing: bool,
    pub closing: Option<TimeUs>,
    pub fading: Option<TimeUs>,
    #[cfg(feature = "dev-tools")]
    pub stopped: bool,
    pub events: u64,
    pub offsets: OffsetRing,
    pub judge_bins: Box<JudgeBins>,
    pub displayed: GaugeIndex,
}

impl PlayView {
    #[must_use]
    pub fn blank(judge_bins: Box<JudgeBins>) -> Self {
        Self {
            finalized: None,
            tally: Tally::default(),
            gauges: Vec::new(),
            notes: NoteFacts::default(),
            input: InputFacts::NONE,
            complete: false,
            playing: false,
            closing: None,
            fading: None,
            #[cfg(feature = "dev-tools")]
            stopped: false,
            events: 0,
            offsets: OffsetRing::EMPTY,
            judge_bins,
            displayed: GaugeIndex(0),
        }
    }
}

pub const OFFSET_SLOTS: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OffsetRing {
    ms: [i32; OFFSET_SLOTS],
    count: u32,
}

impl OffsetRing {
    pub const EMPTY: Self = Self {
        ms: [0; OFFSET_SLOTS],
        count: 0,
    };

    fn offset_of(e: &JudgeEvent) -> Option<i32> {
        let JudgeEventKind::Judged {
            judgment,
            deviation: Some(head),
            release,
            ..
        } = e.kind
        else {
            return None;
        };
        if !matches!(
            judgment,
            Judgment::Perfect | Judgment::Great | Judgment::Good | Judgment::Bad
        ) {
            return None;
        }
        let side = side_deviation(Some(head), release).unwrap_or(head);
        let ms = side.0.saturating_neg() / 1_000;
        Some(i32::try_from(ms).unwrap_or(if ms < 0 { i32::MIN } else { i32::MAX }))
    }

    pub fn record(&mut self, e: &JudgeEvent) {
        if let Some(ms) = Self::offset_of(e) {
            self.push(ms);
        }
    }

    fn push(&mut self, ms: i32) {
        if let Some(slot) = self.ms.get_mut(Self::slot(self.count)) {
            *slot = ms;
        }
        self.count = self.count.wrapping_add(1);
    }

    #[must_use]
    pub const fn slots(&self) -> &[i32; OFFSET_SLOTS] {
        &self.ms
    }

    pub fn clear(&mut self) {
        *self = Self::EMPTY;
    }

    #[must_use]
    pub const fn count(&self) -> u32 {
        self.count
    }

    #[must_use]
    pub const fn head(&self) -> usize {
        Self::slot(self.count)
    }

    pub fn since(&self, seen: u32) -> impl Iterator<Item = i32> + '_ {
        let new = self.count.wrapping_sub(seen).min(SLOTS_U32);
        let first = self.count.wrapping_sub(new);
        (0..new).filter_map(move |i| self.ms.get(Self::slot(first.wrapping_add(i))).copied())
    }

    pub fn recorded(&self) -> impl Iterator<Item = i32> + '_ {
        self.since(0)
    }

    const fn slot(count: u32) -> usize {
        (count % SLOTS_U32) as usize
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "OFFSET_SLOTS is 100, far within u32"
)]
const SLOTS_U32: u32 = OFFSET_SLOTS as u32;

pub type ViewWriter = triple_buffer::Input<PlayView>;

#[derive(Debug)]
pub struct RenderSink {
    effects: rtrb::Producer<JudgeEvent>,
    dropped: Arc<AtomicU64>,
}

impl EventSink for RenderSink {
    fn receive(&mut self, ev: &JudgeEvent) {
        if self.effects.push(*ev).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[derive(Debug)]
pub struct RenderSide {
    effects: rtrb::Consumer<JudgeEvent>,
    view: triple_buffer::Output<PlayView>,
    dropped: Arc<AtomicU64>,
}

impl RenderSide {
    fn pop(&mut self, below: u64) -> Option<JudgeEvent> {
        if self.effects.peek().ok()?.seq >= below {
            return None;
        }
        self.effects.pop().ok()
    }

    pub fn drain_effects(&mut self, mut f: impl FnMut(&JudgeEvent)) {
        while let Some(ev) = self.pop(u64::MAX) {
            f(&ev);
        }
    }

    pub fn drain_effects_up_to(&mut self, n: usize, mut f: impl FnMut(&JudgeEvent)) {
        for _ in 0..n {
            let Some(ev) = self.pop(u64::MAX) else {
                return;
            };
            f(&ev);
        }
    }

    pub fn acquire(&mut self, n: usize, mut f: impl FnMut(&JudgeEvent)) -> &PlayView {
        let events = self.view.read().events;
        for _ in 0..n {
            let Some(ev) = self.pop(events) else {
                break;
            };
            f(&ev);
        }
        self.view.output_buffer()
    }

    pub fn view(&mut self) -> &PlayView {
        self.view.read()
    }

    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

pub fn render_link(
    effect_capacity: usize,
    initial: &PlayView,
) -> (RenderSink, ViewWriter, RenderSide) {
    let (producer, consumer) = rtrb::RingBuffer::new(effect_capacity);
    let (writer, reader) = triple_buffer::triple_buffer(initial);
    let dropped = Arc::new(AtomicU64::new(0));
    (
        RenderSink {
            effects: producer,
            dropped: Arc::clone(&dropped),
        },
        writer,
        RenderSide {
            effects: consumer,
            view: reader,
            dropped,
        },
    )
}

#[cfg(test)]
mod tests {
    use bms_model::TimeUs;
    use eval::{JudgeEvent, JudgeEventKind};

    use super::{PlayView, ViewWriter, render_link};
    use crate::logic::EventSink;

    fn effect(seq: u64) -> JudgeEvent {
        JudgeEvent {
            seq,
            time: TimeUs(0),
            origin: None,
            kind: JudgeEventKind::SongEnd,
        }
    }

    fn seqs(effects: &[JudgeEvent]) -> Vec<u64> {
        effects.iter().map(|e| e.seq).collect()
    }

    fn fresh() -> PlayView {
        PlayView::blank(crate::JudgeBins::boxed())
    }

    fn publish(view: &mut ViewWriter, events: u64) {
        let v = view.input_buffer_mut();
        v.events = events;
        view.publish();
    }

    #[test]
    fn a_frame_drain_stops_at_its_buffer_while_the_queue_refills() {
        const QUEUE: usize = 4;
        let (mut sink, _view, mut side) = render_link(QUEUE, &fresh());
        for seq in 0..4 {
            sink.receive(&effect(seq));
        }
        let mut frame: Vec<JudgeEvent> = Vec::with_capacity(QUEUE);
        let capacity = frame.capacity();
        let mut next = 4;
        side.drain_effects_up_to(capacity, |e| {
            frame.push(*e);
            if next < 7 {
                sink.receive(&effect(next));
                next += 1;
            }
        });
        assert_eq!(seqs(&frame), [0, 1, 2, 3]);
        assert_eq!(frame.capacity(), capacity);
        frame.clear();
        side.drain_effects_up_to(capacity, |e| frame.push(*e));
        assert_eq!(seqs(&frame), [4, 5, 6]);
        for seq in 7..9 {
            sink.receive(&effect(seq));
        }
        let mut left = Vec::new();
        side.drain_effects(|e| left.push(*e));
        assert_eq!(seqs(&left), [7, 8]);
        assert_eq!(side.dropped(), 0);
    }

    #[test]
    fn a_frame_takes_the_effects_its_view_includes() {
        let (mut sink, mut view, mut side) = render_link(8, &fresh());
        for seq in 0..3 {
            sink.receive(&effect(seq));
        }
        publish(&mut view, 2);
        sink.receive(&effect(3));
        let mut frame = Vec::new();
        assert_eq!(side.acquire(8, |e| frame.push(*e)).events, 2);
        assert_eq!(seqs(&frame), [0, 1]);
        publish(&mut view, 4);
        frame.clear();
        assert_eq!(side.acquire(1, |e| frame.push(*e)).events, 4);
        assert_eq!(seqs(&frame), [2]);
        frame.clear();
        side.acquire(8, |e| frame.push(*e));
        assert_eq!(seqs(&frame), [3]);
    }
}
