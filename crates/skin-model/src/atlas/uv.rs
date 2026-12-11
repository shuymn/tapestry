#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameUv {
    pub uv: [f32; 4],
    pub layer: u16,
}

#[derive(Clone, Debug)]
pub struct UvTable {
    sheet: u64,
    frames: Box<[FrameUv]>,
}

impl UvTable {
    pub(crate) fn new(sheet: u64, frames: Box<[FrameUv]>) -> Self {
        Self { sheet, frames }
    }

    #[must_use]
    pub fn get(&self, index: u32) -> Option<FrameUv> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.frames.get(i))
            .copied()
    }

    #[must_use]
    pub fn frames(&self) -> &[FrameUv] {
        &self.frames
    }

    #[must_use]
    pub fn sheet_id(&self) -> u64 {
        self.sheet
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Cycle {
    pub period: i64,
    pub slot: usize,
}

impl Cycle {
    pub(crate) fn frame(self, elapsed: i64, n: u16) -> u32 {
        if n < 2 || self.period < 1 {
            return 0;
        }
        let t = elapsed.max(0) % self.period;
        t.checked_mul(i64::from(n))
            .and_then(|p| u32::try_from(p / self.period).ok())
            .unwrap_or(0)
    }
}
