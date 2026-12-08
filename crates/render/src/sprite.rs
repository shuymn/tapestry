#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bytemuck::{Pod, Zeroable};
pub use skin_model::{Blend, Run};
use skin_model::{ClipId, Filter, Quad, QuadBatch, RunKey};

pub type Sprite = Quad;

pub const FLAG_POOL: u32 = 1 << 15;
pub const FLAG_NEAREST: u32 = 1 << 16;
pub const FLAG_BASE: u32 = 1 << 17;
pub const FLAG_BGA: u32 = 1 << 18;
pub const FLAG_KEY: u32 = 1 << 19;

const _: () = assert!(FLAG_POOL == skin_model::chart_image::POOL_LAYER as u32);
const _: () = assert!(skin_model::bga::PAGE_BUDGET < FLAG_POOL);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Instance {
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
    pub pivot: [f32; 2],
    pub angle: f32,
    pub flags: u32,
}

const _: () = assert!(size_of::<Instance>() == 64);

impl Instance {
    #[must_use]
    pub fn of(s: &Sprite) -> Self {
        let [r, g, b, a] = s.color;
        let nearest = match s.filter {
            Filter::Nearest => FLAG_NEAREST,
            Filter::NearestBase => FLAG_BASE,
            Filter::Linear => 0,
            Filter::Bga => FLAG_BGA,
            Filter::BgaLayer => FLAG_BGA | FLAG_NEAREST | FLAG_KEY,
            Filter::Movie { sampling } => {
                crate::FLAG_VIDEO
                    | if sampling.bt601() {
                        crate::FLAG_VIDEO_BT601
                    } else {
                        0
                    }
                    | if sampling.full() {
                        crate::FLAG_VIDEO_FULL
                    } else {
                        0
                    }
                    | crate::chroma_flags(sampling.chroma())
            }
        };
        Self {
            rect: s.rect,
            uv: s.uv,
            color: [r * a, g * a, b * a, a],
            pivot: s.pivot,
            angle: s.angle,
            flags: u32::from(s.layer) | nearest,
        }
    }
}

#[derive(Debug)]
pub struct SpriteBatch {
    quads: QuadBatch,
}

impl SpriteBatch {
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        let n = u32::try_from(capacity).unwrap_or(u32::MAX);
        Self::with_reserve(n, n, 0, 0)
    }

    #[must_use]
    pub fn with_reserve(
        sprites: u32,
        runs: u32,
        reserved_sprites: u32,
        reserved_runs: u32,
    ) -> Self {
        Self {
            quads: QuadBatch::with_reserve(sprites, runs, reserved_sprites, reserved_runs),
        }
    }

    pub fn clear(&mut self) {
        self.quads.clear();
    }

    pub(crate) fn open_reserve(&mut self) {
        self.quads.open_reserve();
    }

    pub fn push(&mut self, blend: Blend, sprite: Sprite) -> bool {
        self.push_clipped(blend, None, sprite)
    }

    pub fn push_clipped(&mut self, blend: Blend, clip: Option<ClipId>, sprite: Sprite) -> bool {
        self.quads.push(RunKey { blend, clip }, sprite)
    }

    pub fn quads_mut(&mut self) -> &mut QuadBatch {
        &mut self.quads
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn quads(&self) -> &QuadBatch {
        &self.quads
    }

    #[must_use]
    pub fn is_full(&self) -> bool {
        self.quads.is_full()
    }

    #[must_use]
    pub const fn movies(&self) -> [bool; skin_model::movie::SLOTS] {
        self.quads.movies()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.quads.quads().len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.quads.quads().is_empty()
    }

    #[must_use]
    pub fn capacity(&self) -> usize {
        usize::try_from(self.quads.capacity().0).unwrap_or(usize::MAX)
    }

    #[must_use]
    pub fn run_capacity(&self) -> usize {
        usize::try_from(self.quads.capacity().1).unwrap_or(usize::MAX)
    }

    #[must_use]
    pub fn total_run_capacity(&self) -> usize {
        usize::try_from(self.quads.total_capacity().1).unwrap_or(usize::MAX)
    }

    #[must_use]
    pub fn total_capacity(&self) -> usize {
        usize::try_from(self.quads.total_capacity().0).unwrap_or(usize::MAX)
    }

    pub fn stage(&self, out: &mut Vec<Instance>) {
        out.clear();
        let room = out.capacity();
        out.extend(self.sprites().iter().take(room).map(Instance::of));
    }

    #[must_use]
    pub fn dropped(&self) -> u32 {
        self.quads.dropped()
    }

    #[must_use]
    pub fn sprites(&self) -> &[Sprite] {
        self.quads.quads()
    }

    #[must_use]
    pub fn runs(&self) -> &[Run] {
        self.quads.runs()
    }

    pub fn blended(&self, blend: Blend) -> impl Iterator<Item = &Sprite> {
        let sprites = self.sprites();
        self.runs()
            .iter()
            .filter(move |r| r.key.blend == blend)
            .flat_map(move |r| {
                let range = usize::try_from(r.start).unwrap_or(usize::MAX)
                    ..usize::try_from(r.end).unwrap_or(usize::MAX);
                sprites.get(range).unwrap_or_default()
            })
    }
}

#[cfg(test)]
mod tests {
    use std::mem::offset_of;

    use super::*;

    fn sprite(x: f32) -> Sprite {
        Sprite {
            rect: [x, 2.0, 3.0, 4.0],
            ..Sprite::default()
        }
    }

    fn run(blend: Blend, clip: Option<u16>, start: u32, end: u32) -> Run {
        Run {
            key: RunKey {
                blend,
                clip: clip.map(ClipId),
            },
            clip_rect: None,
            start,
            end,
        }
    }

    #[test]
    fn push_beyond_capacity_is_dropped_and_counted() {
        let mut batch = SpriteBatch::with_capacity(3);
        assert!(batch.push(Blend::Alpha, sprite(1.0)));
        assert!(batch.push(Blend::Add, sprite(5.0)));
        assert!(!batch.is_full());
        assert!(batch.push(Blend::Alpha, sprite(7.0)));
        assert!(batch.is_full());
        assert!(!batch.push(Blend::Add, sprite(9.0)));
        assert!(!batch.push_clipped(Blend::Alpha, Some(ClipId(0)), sprite(11.0)));
        assert_eq!(batch.len(), 3);
        assert_eq!(batch.dropped(), 2);
        batch.clear();
        assert!(batch.is_empty());
        assert!(batch.runs().is_empty());
        assert_eq!(batch.dropped(), 0);
        assert!(batch.push(Blend::Add, sprite(13.0)));
    }

    #[test]
    fn alpha_after_additive_keeps_its_place() {
        let mut batch = SpriteBatch::with_capacity(8);
        assert!(batch.push(Blend::Alpha, sprite(1.0)));
        assert!(batch.push(Blend::Alpha, sprite(2.0)));
        assert!(batch.push(Blend::Add, sprite(3.0)));
        assert!(batch.push(Blend::Alpha, sprite(4.0)));
        assert_eq!(
            batch.runs(),
            [
                run(Blend::Alpha, None, 0, 2),
                run(Blend::Add, None, 2, 3),
                run(Blend::Alpha, None, 3, 4),
            ]
        );
        let xs = |s: &[Instance]| s.iter().map(|i| i.rect[0]).collect::<Vec<_>>();
        let mut staged = Vec::with_capacity(8);
        batch.stage(&mut staged);
        assert_eq!(xs(&staged), [1.0, 2.0, 3.0, 4.0]);
        let alpha: Vec<_> = batch.blended(Blend::Alpha).map(|s| s.rect[0]).collect();
        assert_eq!(alpha, [1.0, 2.0, 4.0]);
        let additive: Vec<_> = batch.blended(Blend::Add).map(|s| s.rect[0]).collect();
        assert_eq!(additive, [3.0]);
    }

    #[test]
    fn clips_break_runs() {
        let mut batch = SpriteBatch::with_capacity(8);
        let a = Some(ClipId(0));
        let b = Some(ClipId(1));
        assert!(batch.push_clipped(Blend::Alpha, a, sprite(1.0)));
        assert!(batch.push_clipped(Blend::Alpha, a, sprite(2.0)));
        assert!(batch.push_clipped(Blend::Alpha, b, sprite(3.0)));
        assert!(batch.push(Blend::Alpha, sprite(4.0)));
        assert!(batch.push_clipped(Blend::Add, None, sprite(5.0)));
        assert!(batch.push_clipped(Blend::Add, b, sprite(6.0)));
        assert_eq!(
            batch.runs(),
            [
                run(Blend::Alpha, Some(0), 0, 2),
                run(Blend::Alpha, Some(1), 2, 3),
                run(Blend::Alpha, None, 3, 4),
                run(Blend::Add, None, 4, 5),
                run(Blend::Add, Some(1), 5, 6),
            ]
        );
    }

    #[test]
    fn staging_stops_at_the_staging_capacity() {
        let mut batch = SpriteBatch::with_capacity(4);
        for x in [1.0, 2.0, 3.0] {
            assert!(batch.push(Blend::Alpha, sprite(x)));
        }
        let mut staged = Vec::with_capacity(2);
        let room = staged.capacity();
        batch.stage(&mut staged);
        assert_eq!(staged.len(), room);
        assert_eq!(staged.capacity(), room);
    }

    #[test]
    fn staging_premultiplies_the_tint_once() {
        let s = Sprite {
            rect: [1.0, 2.0, 3.0, 4.0],
            uv: [0.5, 0.25, 0.75, 1.0],
            color: [1.0, 0.5, 0.25, 0.5],
            pivot: [7.0, 8.0],
            angle: 1.5,
            layer: 3,
            filter: Filter::Linear,
        };
        let i = Instance::of(&s);
        assert_eq!(i.rect, s.rect);
        assert_eq!(i.uv, s.uv);
        assert_eq!(i.color, [0.5, 0.25, 0.125, 0.5]);
        assert_eq!((i.pivot, i.angle), (s.pivot, s.angle));
        assert_eq!(i.flags, 3);
        let opaque = Sprite {
            color: [0.2, 0.4, 0.6, 1.0],
            ..s
        };
        assert_eq!(Instance::of(&opaque).color, opaque.color);
    }

    #[test]
    fn staging_packs_the_layer_and_keeps_the_built_in_uv() {
        let glyph = Sprite {
            uv: [8.0 / 128.0, 16.0 / 128.0, 13.0 / 128.0, 23.0 / 128.0],
            ..Sprite::default()
        };
        let i = Instance::of(&glyph);
        assert_eq!(i.uv, glyph.uv);
        assert_eq!(i.flags, 0);
        let pixel_art = Sprite {
            layer: 0x1234,
            filter: Filter::Nearest,
            ..Sprite::default()
        };
        assert_eq!(Instance::of(&pixel_art).flags, 0x1_1234);
        assert_eq!(FLAG_NEAREST, 0x1_0000);
        let grid = Sprite {
            layer: 0x1234,
            filter: Filter::NearestBase,
            ..Sprite::default()
        };
        assert_eq!(Instance::of(&grid).flags, 0x2_1234);
        assert_eq!(FLAG_BASE, 0x2_0000);
        let pooled = Sprite {
            layer: skin_model::chart_image::POOL_LAYER | 3,
            filter: Filter::Nearest,
            ..Sprite::default()
        };
        assert_eq!(Instance::of(&pooled).flags, FLAG_NEAREST | FLAG_POOL | 3);
        assert_eq!(FLAG_POOL, 0x8000);
    }

    #[test]
    fn instance_fields_sit_where_the_shader_reads_them() {
        assert_eq!(size_of::<Instance>(), 64);
        assert_eq!(offset_of!(Instance, rect), 0);
        assert_eq!(offset_of!(Instance, uv), 16);
        assert_eq!(offset_of!(Instance, color), 32);
        assert_eq!(offset_of!(Instance, pivot), 48);
        assert_eq!(offset_of!(Instance, angle), 56);
        assert_eq!(offset_of!(Instance, flags), 60);
    }
}
