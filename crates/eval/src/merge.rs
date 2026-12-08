#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::collections::VecDeque;

use bms_model::TimeUs;

use crate::input::{DeviceProfile, PhysicalInputEvent, SourceId, evaluation_time};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceState {
    Open,
    Closed,
    Retired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Published {
    pub received_up_to: TimeUs,
    pub state: SourceState,
}

impl Published {
    #[must_use]
    pub const fn open(received_up_to: TimeUs) -> Self {
        Self {
            received_up_to,
            state: SourceState::Open,
        }
    }

    #[must_use]
    pub const fn closed(final_watermark: TimeUs) -> Self {
        Self {
            received_up_to: final_watermark,
            state: SourceState::Closed,
        }
    }

    pub fn retire_if_drained(&mut self, nothing_queued: bool, staged: &Staged) {
        if self.state == SourceState::Closed && nothing_queued && staged.is_empty() {
            self.state = SourceState::Retired;
        }
    }
}

#[must_use]
pub fn watermark(published: &[Published], device: &DeviceProfile) -> Option<TimeUs> {
    published
        .iter()
        .enumerate()
        .filter(|(_, p)| p.state != SourceState::Retired)
        .map(|(i, p)| {
            let offset = u16::try_from(i).map_or(TimeUs(0), |id| device.offset(SourceId(id)));
            TimeUs(p.received_up_to.0.saturating_sub(offset.0))
        })
        .min()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageError {
    Full,
    OtherSource,
}

#[derive(Clone, Debug)]
pub struct Staged {
    source: SourceId,
    events: VecDeque<PhysicalInputEvent>,
    capacity: usize,
}

impl Staged {
    #[must_use]
    pub fn with_capacity(source: SourceId, capacity: usize) -> Self {
        Self {
            source,
            events: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    #[must_use]
    pub const fn source(&self) -> SourceId {
        self.source
    }

    pub fn push(&mut self, ev: PhysicalInputEvent) -> Result<(), StageError> {
        if ev.source != self.source {
            return Err(StageError::OtherSource);
        }
        if self.events.len() >= self.capacity {
            return Err(StageError::Full);
        }
        self.events.push_back(ev);
        Ok(())
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }
}

pub fn merge(
    staged: &mut [Staged],
    device: &DeviceProfile,
    up_to: TimeUs,
    out: &mut Vec<PhysicalInputEvent>,
) {
    loop {
        let mut best: Option<(TimeUs, SourceId, usize)> = None;
        for (i, s) in staged.iter().enumerate() {
            let Some(front) = s.events.front() else {
                continue;
            };
            let t = evaluation_time(front, device);
            if t > up_to {
                continue;
            }
            if best.is_none_or(|(bt, bs, _)| (t, s.source) < (bt, bs)) {
                best = Some((t, s.source, i));
            }
        }
        let Some((_, _, i)) = best else {
            return;
        };
        if let Some(ev) = staged.get_mut(i).and_then(|s| s.events.pop_front()) {
            out.push(ev);
        }
    }
}
