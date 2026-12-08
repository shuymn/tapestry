#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use skin_model::{BuildError, Canvas, ClipId};

use crate::overlay::{self, OVERLAY_RUNS, OVERLAY_SPRITES};
use crate::projection::{ClipTable, Projection};
use crate::{Blend, FrameInput, Instance, LoadingFrame, PlaySkin, Run, Sprite, SpriteBatch};

#[derive(Debug)]
pub struct Staging {
    batch: SpriteBatch,
    instances: Vec<Instance>,
    projection: Projection,
    clips: ClipTable,
    scissors: Vec<Option<[u32; 4]>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scissor {
    Full,
    Rect([u32; 4]),
    Empty,
}

impl Staging {
    #[must_use]
    pub fn new(capacity: u32, canvas: &Canvas) -> Self {
        Self::with_runs(capacity, capacity, canvas)
    }

    #[must_use]
    pub fn with_runs(capacity: u32, runs: u32, canvas: &Canvas) -> Self {
        let batch = Self::sized(capacity, runs);
        Self {
            instances: Vec::with_capacity(batch.total_capacity()),
            batch,
            projection: Projection::new(canvas),
            clips: ClipTable::default(),
            scissors: Vec::new(),
        }
    }

    fn sized(sprites: u32, runs: u32) -> SpriteBatch {
        SpriteBatch::with_reserve(sprites, runs, OVERLAY_SPRITES, OVERLAY_RUNS)
    }

    #[must_use]
    pub fn capacity(&self) -> usize {
        self.batch.capacity()
    }

    #[must_use]
    pub fn run_capacity(&self) -> usize {
        self.batch.run_capacity()
    }

    #[must_use]
    pub fn instance_capacity(&self) -> usize {
        self.batch.total_capacity()
    }

    pub fn set_capacity(&mut self, capacity: u32, runs: u32) {
        let batch = Self::sized(capacity, runs);
        if batch.total_capacity() == self.batch.total_capacity() {
            self.instances.clear();
        } else {
            self.instances = Vec::with_capacity(batch.total_capacity());
        }
        self.batch = batch;
    }

    #[must_use]
    pub const fn clips(&self) -> &ClipTable {
        &self.clips
    }

    #[must_use]
    pub fn bytes(&self) -> u64 {
        let sprites = self.batch.total_capacity() * size_of::<crate::Sprite>();
        let runs = self.batch.total_run_capacity() * size_of::<crate::Run>();
        let instances = 2 * self.instances.capacity() * size_of::<Instance>();
        let clips = self.clips.len() * (size_of::<[f32; 4]>() + size_of::<Option<[u32; 4]>>());
        u64::try_from(sprites + runs + instances + clips).unwrap_or(u64::MAX)
    }

    pub fn set_clips(&mut self, clips: ClipTable) {
        self.scissors = vec![None; clips.len()];
        self.clips = clips;
        self.clips.project(&self.projection, &mut self.scissors);
    }

    pub fn project(&mut self, canvas: &Canvas) {
        self.projection = Projection::new(canvas);
        self.clips.project(&self.projection, &mut self.scissors);
    }

    #[must_use]
    pub fn projection(&self) -> Projection {
        self.projection
    }

    #[must_use]
    pub fn scissor(&self, clip: Option<ClipId>) -> Scissor {
        let Some(id) = clip else {
            return Scissor::Full;
        };
        match self.scissors.get(usize::from(id.0)) {
            Some(Some(rect)) => Scissor::Rect(*rect),
            _ => Scissor::Empty,
        }
    }

    #[must_use]
    pub fn run_scissor(&self, run: &Run) -> Scissor {
        let fixed = self.scissor(run.key.clip);
        let Some(rect) = run.clip_rect else {
            return fixed;
        };
        let Some(inline) = self.projection.scissor(rect.rect()) else {
            return Scissor::Empty;
        };
        match fixed {
            Scissor::Full => Scissor::Rect(inline),
            Scissor::Rect(fixed) => intersect(fixed, inline).map_or(Scissor::Empty, Scissor::Rect),
            Scissor::Empty => Scissor::Empty,
        }
    }

    pub fn build(&mut self, skin: &mut dyn PlaySkin, f: &FrameInput<'_>) -> Result<(), BuildError> {
        self.batch.clear();
        self.instances.clear();
        if let Err(e) = skin.build(f, &mut self.batch) {
            self.batch.clear();
            return Err(e);
        }
        overlay::draw(f.overlay, &mut self.batch);
        self.batch.stage(&mut self.instances);
        Ok(())
    }

    pub fn build_loading(
        &mut self,
        skin: &mut dyn PlaySkin,
        f: &LoadingFrame<'_>,
    ) -> Result<(), BuildError> {
        self.batch.clear();
        self.instances.clear();
        if let Err(e) = skin.build_loading(f, &mut self.batch) {
            self.batch.clear();
            return Err(e);
        }
        self.batch.stage(&mut self.instances);
        Ok(())
    }

    pub fn build_with(
        &mut self,
        build: impl FnOnce(&mut skin_model::QuadBatch) -> Result<(), BuildError>,
        reserve: &[Sprite],
    ) -> Result<(), BuildError> {
        self.batch.clear();
        self.instances.clear();
        if let Err(e) = build(self.batch.quads_mut()) {
            self.batch.clear();
            return Err(e);
        }
        self.batch.open_reserve();
        for s in reserve {
            self.batch.push(Blend::Alpha, *s);
        }
        self.batch.stage(&mut self.instances);
        Ok(())
    }

    pub fn fill(&mut self, push: impl FnOnce(&mut SpriteBatch)) {
        self.batch.clear();
        push(&mut self.batch);
        self.batch.stage(&mut self.instances);
    }

    #[must_use]
    pub fn instances(&self) -> &[Instance] {
        &self.instances
    }

    #[must_use]
    pub fn batch(&self) -> &SpriteBatch {
        &self.batch
    }
}

fn intersect(a: [u32; 4], b: [u32; 4]) -> Option<[u32; 4]> {
    let [ax, ay, aw, ah] = a;
    let [bx, by, bw, bh] = b;
    let (x0, y0) = (ax.max(bx), ay.max(by));
    let x1 = ax.saturating_add(aw).min(bx.saturating_add(bw));
    let y1 = ay.saturating_add(ah).min(by.saturating_add(bh));
    (x0 < x1 && y0 < y1).then(|| [x0, y0, x1 - x0, y1 - y0])
}

#[cfg(test)]
mod tests {
    use skin_model::{Canvas, ClipId, ClipRect, Fit, RunKey};

    use super::{Scissor, Staging};
    use crate::projection::ClipTable;
    use crate::{Blend, Run, Sprite};

    #[test]
    fn scissors_follow_the_projection() {
        let mut s = Staging::new(8, &Canvas::new([1920, 1080], Fit::Fixed));
        s.set_clips(
            ClipTable::new(vec![[100.0, 200.0, 300.0, 400.0], [10.0, 10.0, 0.4, 5.0]]).unwrap(),
        );
        assert_eq!(s.scissor(None), Scissor::Full);
        assert_eq!(
            s.scissor(Some(ClipId(0))),
            Scissor::Rect([100, 200, 300, 400])
        );
        assert_eq!(s.scissor(Some(ClipId(1))), Scissor::Empty);
        assert_eq!(s.scissor(Some(ClipId(2))), Scissor::Empty);
        s.project(&Canvas::new([960, 540], Fit::Fixed));
        assert_eq!(
            s.scissor(Some(ClipId(0))),
            Scissor::Rect([50, 100, 150, 200])
        );
        assert_eq!(s.projection().target(), [960, 540]);
    }

    #[test]
    fn inline_clips_intersect_the_fixed_clip() {
        let run = |clip: Option<u16>, rect: Option<[f32; 4]>| Run {
            key: RunKey {
                blend: Blend::Alpha,
                clip: clip.map(ClipId),
            },
            clip_rect: rect.map(|r| ClipRect::new(r).unwrap()),
            start: 0,
            end: 1,
        };
        let mut s = Staging::new(8, &Canvas::new([1920, 1080], Fit::Fixed));
        s.set_clips(
            ClipTable::new(vec![[100.0, 200.0, 300.0, 400.0], [10.0, 10.0, 0.4, 5.0]]).unwrap(),
        );
        assert_eq!(s.run_scissor(&run(None, None)), Scissor::Full);
        assert_eq!(
            s.run_scissor(&run(None, Some([50.0, 60.0, 70.0, 80.0]))),
            Scissor::Rect([50, 60, 70, 80])
        );
        assert_eq!(
            s.run_scissor(&run(Some(0), Some([250.0, 150.0, 1_000.0, 100.0]))),
            Scissor::Rect([250, 200, 150, 50])
        );
        assert_eq!(
            s.run_scissor(&run(Some(0), Some([1_000.0, 900.0, 10.0, 10.0]))),
            Scissor::Empty
        );
        assert_eq!(
            s.run_scissor(&run(Some(0), Some([400.0, 200.0, 10.0, 10.0]))),
            Scissor::Empty
        );
        assert_eq!(
            s.run_scissor(&run(Some(1), Some([0.0, 0.0, 1_920.0, 1_080.0]))),
            Scissor::Empty
        );
        assert_eq!(
            s.run_scissor(&run(None, Some([-10.0, 1_000.0, 3_000.0, 500.0]))),
            Scissor::Rect([0, 1_000, 1_920, 80])
        );
        s.project(&Canvas::new([960, 540], Fit::Fixed));
        assert_eq!(
            s.run_scissor(&run(Some(0), Some([101.0, 201.0, 400.0, 201.0]))),
            Scissor::Rect([51, 101, 149, 100])
        );
        assert_eq!(
            s.run_scissor(&run(None, Some([10.0, 10.0, 0.5, 10.0]))),
            Scissor::Empty
        );
    }

    #[test]
    fn filling_stages_the_sprites() {
        let mut s = Staging::new(4, &Canvas::new([1920, 1080], Fit::Fixed));
        s.fill(|b| {
            b.push(
                Blend::Alpha,
                Sprite {
                    uv: [0.5; 4],
                    ..Sprite::default()
                },
            );
        });
        assert_eq!(s.instances().len(), 1);
        assert_eq!(s.instances()[0].uv, [0.5; 4]);
        assert_eq!(s.batch().len(), 1);
        assert_eq!(s.capacity(), 4);
    }
}
