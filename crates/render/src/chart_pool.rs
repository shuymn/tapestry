#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::atomic::{AtomicU64, Ordering};

use skin_model::MIP_LEVELS;
use skin_model::chart_image::{
    ChartCells, ChartKey, ChartTable, ChartUv, Fitted, POOL_LAYER, Slot,
};

use crate::gpu::Gpu;
use crate::skin_atlas;

pub const POOL_MAX_SLOTS: u16 = 48;

pub const POOL_MAX_TEXELS: u64 = 16 << 20;

static GENERATIONS: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolLayout {
    pub generation: u64,
    pub slots: u16,
    pub cells: ChartCells,
    pub side: u32,
    pub layers: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PoolWriteError {
    #[error("the pool generation is not live")]
    Stale,
    #[error("the pool write was refused")]
    Refused,
    #[error("the device was lost")]
    DeviceLost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Grid {
    cells: ChartCells,
    side: u32,
    pair: [u32; 2],
    cols: u32,
    rows: u32,
    max_layers: u32,
}

impl Grid {
    pub(crate) fn of(cells: ChartCells, side: u32, limits: &wgpu::Limits) -> Option<Self> {
        let size = |c: Option<Slot>| c.map_or([0, 0], Slot::size);
        let [sw, sh] = size(cells.stage);
        let [bw, bh] = size(cells.banner);
        let pair = [sw.max(bw), sh.saturating_add(bh)];
        let [pw, ph] = pair;
        if pw == 0 || ph == 0 || side > limits.max_texture_dimension_2d {
            return None;
        }
        let (cols, rows) = (side / pw, side / ph);
        let per_layer = cols.checked_mul(rows).filter(|&n| n > 0)?;
        let layer = u64::from(side) * u64::from(side);
        let by_slots = u32::from(POOL_MAX_SLOTS).div_ceil(per_layer);
        let by_texels = u32::try_from(POOL_MAX_TEXELS / layer)
            .unwrap_or(u32::MAX)
            .max(1);
        let max_layers = by_slots
            .min(by_texels)
            .min(limits.max_texture_array_layers)
            .max(1);
        Some(Self {
            cells,
            side,
            pair,
            cols,
            rows,
            max_layers,
        })
    }

    pub(crate) fn layer_texels(&self) -> u64 {
        u64::from(self.side) * u64::from(self.side)
    }

    pub(crate) const fn max_layers(&self) -> u32 {
        self.max_layers
    }

    fn slots(&self, layers: u32) -> u16 {
        let n = self.cols.saturating_mul(self.rows).saturating_mul(layers);
        u16::try_from(n).map_or(POOL_MAX_SLOTS, |n| n.min(POOL_MAX_SLOTS))
    }

    fn origin(&self, slot: u16) -> Option<(u32, [u32; 2])> {
        let per_layer = self.cols.checked_mul(self.rows).filter(|&n| n > 0)?;
        let slot = u32::from(slot);
        let (layer, i) = (slot / per_layer, slot % per_layer);
        let [pw, ph] = self.pair;
        Some((layer, [(i % self.cols) * pw, (i / self.cols) * ph]))
    }
}

#[derive(Clone, Copy, Debug)]
struct Record {
    stage: Option<ChartUv>,
    banner: Option<ChartUv>,
}

const READ_BACK: wgpu::TextureUsages = if cfg!(test) {
    wgpu::TextureUsages::COPY_SRC
} else {
    wgpu::TextureUsages::empty()
};

pub(crate) struct ChartPool {
    grid: Grid,
    layers: u32,
    generation: u64,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    records: [Option<Record>; POOL_MAX_SLOTS as usize],
    last_use: AtomicU64,
}

#[derive(Debug)]
pub(crate) struct RetiredPool {
    pub(crate) texture: wgpu::Texture,
    pub(crate) layers: u32,
    pub(crate) layer_texels: u64,
    pub(crate) last_use: u64,
}

impl RetiredPool {
    pub(crate) const fn texels(&self) -> u64 {
        self.layer_texels.saturating_mul(self.layers as u64)
    }

    pub(crate) fn bytes(&self) -> u64 {
        let side = u64::from(self.texture.width());
        (0..self.texture.mip_level_count())
            .map(|k| (side >> k) * (side >> k) * 4)
            .sum::<u64>()
            .saturating_mul(u64::from(self.layers))
    }
}

impl ChartPool {
    /// One zero texel is written to each level, so the device zeroes the
    /// levels now and not at the first write.
    pub(crate) fn create(gpu: &Gpu, grid: Grid, layers: u32) -> Self {
        let layers = layers.clamp(1, grid.max_layers);
        let levels = u32::try_from(MIP_LEVELS).unwrap_or(1);
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("chart pool"),
            size: wgpu::Extent3d {
                width: grid.side,
                height: grid.side,
                depth_or_array_layers: layers,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | READ_BACK,
            view_formats: &[],
        });
        for layer in 0..layers {
            for level in 0..levels {
                crate::upload::write_unpaced(
                    gpu,
                    &crate::upload::Band {
                        texture: &texture,
                        layer,
                        level,
                        origin: [0, 0],
                        size: [1, 1],
                        bytes: &[0; 4],
                    },
                );
            }
        }
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("chart pool"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..wgpu::TextureViewDescriptor::default()
        });
        Self {
            grid,
            layers,
            generation: GENERATIONS.fetch_add(1, Ordering::Relaxed),
            texture,
            view,
            records: [None; POOL_MAX_SLOTS as usize],
            last_use: AtomicU64::new(gpu.queued_use()),
        }
    }

    pub(crate) fn mark(&self, number: u64) {
        self.last_use.fetch_max(number, Ordering::AcqRel);
    }

    pub(crate) fn last_use(&self) -> u64 {
        self.last_use.load(Ordering::Acquire)
    }

    pub(crate) fn retire(self) -> RetiredPool {
        let layer_texels = self.grid.layer_texels();
        RetiredPool {
            last_use: self.last_use(),
            layers: self.layers,
            layer_texels,
            texture: self.texture,
        }
    }

    pub(crate) fn layout(&self) -> PoolLayout {
        PoolLayout {
            generation: self.generation,
            slots: self.grid.slots(self.layers),
            cells: self.grid.cells,
            side: self.grid.side,
            layers: self.layers,
        }
    }

    pub(crate) const fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) const fn layers(&self) -> u32 {
        self.layers
    }

    pub(crate) const fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    #[cfg(test)]
    pub(crate) const fn texture(&self) -> &wgpu::Texture {
        &self.texture
    }

    pub(crate) fn table(&self, slot: u16, key: ChartKey) -> Option<ChartTable> {
        let r = self.records.get(usize::from(slot))?.as_ref()?;
        Some(ChartTable::new(r.stage, None, r.banner).keyed(key))
    }

    pub(crate) fn write(
        &mut self,
        gpu: &Gpu,
        slot: u16,
        stage: Option<&Fitted>,
        banner: Option<&Fitted>,
        fault: Option<fn(&Gpu)>,
    ) -> Result<(), PoolWriteError> {
        let in_pool = slot < self.grid.slots(self.layers);
        let (Some((layer, [x, y])), Some(record)) = (
            self.grid.origin(slot).filter(|_| in_pool),
            self.records.get_mut(usize::from(slot)),
        ) else {
            return Err(PoolWriteError::Stale);
        };
        *record = None;
        let stage_h = self.grid.cells.stage.map_or(0, |c| c.size()[1]);
        let side = self.grid.side;
        let tag = u16::try_from(layer)
            .ok()
            .filter(|l| l & POOL_LAYER == 0)
            .ok_or(PoolWriteError::Refused)?
            | POOL_LAYER;
        let place = |fit: Option<&Fitted>, cell: Option<Slot>, origin: [u32; 2]| match fit {
            None => Ok(None),
            Some(f) => cell
                .and_then(|c| ChartUv::at(f, origin, c, side, tag))
                .filter(|_| f.levels().len() == MIP_LEVELS)
                .map(Some)
                .ok_or(PoolWriteError::Refused),
        };
        let stage_at = [x, y];
        let banner_at = [x, y.saturating_add(stage_h)];
        let stage_uv = place(stage, self.grid.cells.stage, stage_at)?;
        let banner_uv = place(banner, self.grid.cells.banner, banner_at)?;
        let ((), refused) = skin_atlas::scoped(gpu.device(), || {
            for (fit, origin) in [(stage, stage_at), (banner, banner_at)] {
                let Some(f) = fit else {
                    continue;
                };
                for ((k, bytes), level) in (0_u32..).zip(f.levels()).zip(0..) {
                    let Some(size) = f.level_size(level) else {
                        continue;
                    };
                    crate::upload::write_unpaced(
                        gpu,
                        &crate::upload::Band {
                            texture: &self.texture,
                            layer,
                            level: k,
                            origin: origin.map(|o| o >> k),
                            size,
                            bytes,
                        },
                    );
                }
            }
            if let Some(fault) = fault {
                fault(gpu);
            }
        });
        // Queued, whatever the scopes report: the next submission carries
        // the writes.
        self.last_use.fetch_max(gpu.queued_use(), Ordering::AcqRel);
        if refused.is_some() {
            return Err(PoolWriteError::Refused);
        }
        *record = Some(Record {
            stage: stage_uv,
            banner: banner_uv,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use skin_model::chart_image::{ChartCells, Slot};

    use super::{Grid, POOL_MAX_SLOTS};

    fn cells(stage: Option<[u32; 2]>, banner: Option<[u32; 2]>) -> ChartCells {
        ChartCells {
            stage: stage.map(|s| Slot::new(s).unwrap()),
            banner: banner.map(|b| Slot::new(b).unwrap()),
            ..ChartCells::NONE
        }
    }

    #[test]
    fn a_grid_holds_cell_pairs_within_its_caps() {
        let limits = wgpu::Limits::default();
        let g = Grid::of(cells(Some([448, 640]), Some([448, 256])), 2_048, &limits).unwrap();
        assert_eq!((g.cols, g.rows, g.max_layers()), (4, 2, 4));
        assert_eq!(g.slots(4), 32);
        assert_eq!(g.origin(0), Some((0, [0, 0])));
        assert_eq!(g.origin(5), Some((0, [448, 896])));
        assert_eq!(g.origin(9), Some((1, [448, 0])));
        let g = Grid::of(cells(None, Some([256, 64])), 2_048, &limits).unwrap();
        assert_eq!((g.max_layers(), g.slots(1)), (1, POOL_MAX_SLOTS));
        let g = Grid::of(cells(Some([1_024, 1_024]), None), 8_192, &limits).unwrap();
        assert_eq!(g.max_layers(), 1);
        assert_eq!(Grid::of(ChartCells::NONE, 2_048, &limits), None);
        assert_eq!(
            Grid::of(cells(Some([448, 640]), None), 16_384, &limits),
            None
        );
    }
}
