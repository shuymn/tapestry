use game::{Playback, ReplaySlot, ReplaySlots, SlotError, SlotState};

#[derive(Debug, Default)]
pub struct ReplayCache {
    store: Option<ReplaySlots>,
    cached: Option<([u8; 32], [bool; 4])>,
}

impl ReplayCache {
    pub fn new(store: ReplaySlots) -> Self {
        Self {
            store: Some(store),
            cached: None,
        }
    }

    pub fn sync(&mut self, chart: Option<&[u8; 32]>) -> [bool; 4] {
        let (Some(chart), Some(store)) = (chart, &self.store) else {
            self.cached = None;
            return [false; 4];
        };
        if let Some((cached, held)) = self.cached
            && cached == *chart
        {
            return held;
        }
        let held = store.states(chart).map(SlotState::held);
        self.cached = Some((*chart, held));
        held
    }

    pub fn read(&self, chart: &[u8; 32], slot: ReplaySlot) -> Result<Playback, SlotError> {
        self.store
            .as_ref()
            .ok_or(SlotError::Empty(slot.number()))?
            .read(chart, slot)
    }

    pub fn clear(&mut self) {
        self.cached = None;
    }
}
