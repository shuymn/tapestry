#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use skin_model::{AtlasLimits, MAX_ATLAS_TEXELS, MIP_LEVELS, PAGE_SIDE_STEP};

use crate::atlas::{ATLAS_SIZE, build_atlas};
use crate::gpu::Gpu;

pub const RESERVED_LAYERS: u32 = 1;

pub type PageLevels<'a> = [&'a [u8]; MIP_LEVELS];

#[derive(Clone, Copy, Debug)]
pub struct AtlasPages<'a> {
    pub side: u32,
    pub pages: &'a [PageLevels<'a>],
    pub text_layer: bool,
    pub chart_layer: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error(
        "the page side {side} is not a multiple of {PAGE_SIDE_STEP} from {ATLAS_SIZE} to the device's {max}"
    )]
    Side { side: u32, max: u32 },
    #[error("{layers} layers, past the device's {max}")]
    Layers { layers: u64, max: u32 },
    #[error("{texels} texels, past {MAX_ATLAS_TEXELS}")]
    Texels { texels: u64 },
    #[error("page {page}'s level {level} holds {len} bytes, not {expected}")]
    Level {
        page: usize,
        level: usize,
        len: usize,
        expected: u64,
    },
    #[error(transparent)]
    Residency(#[from] crate::residency::ResidencyError),
    #[error("the device refused the atlas")]
    Device(#[source] wgpu::Error),
}

#[must_use]
pub fn atlas_limits(device: &wgpu::Device) -> AtlasLimits {
    let l = device.limits();
    AtlasLimits {
        max_side: l.max_texture_dimension_2d,
        max_layers: l.max_texture_array_layers,
        reserved_layers: RESERVED_LAYERS,
    }
}

const MAX_ATLAS_LAYERS: u32 = 1 << 15;

const _: () = assert!((MAX_ATLAS_LAYERS - 1) & crate::sprite::FLAG_POOL == 0);
const _: () = assert!(MAX_ATLAS_LAYERS <= crate::sprite::FLAG_POOL);

pub(crate) fn scoped<T>(
    device: &wgpu::Device,
    work: impl FnOnce() -> T,
) -> (T, Option<wgpu::Error>) {
    let out_of_memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let invalid = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let out = work();
    #[cfg(feature = "dev-tools")]
    let popping = crate::probe::Span::start();
    // Popped in the reverse order of their pushes.
    let refused = pollster::block_on(invalid.pop());
    let refused = refused.or(pollster::block_on(out_of_memory.pop()));
    #[cfg(feature = "dev-tools")]
    crate::probe::POP_US.store(
        crate::probe::us(popping.elapsed()),
        std::sync::atomic::Ordering::Relaxed,
    );
    (out, refused)
}

pub(crate) fn check_pages(
    pages: &AtlasPages<'_>,
    limits: &wgpu::Limits,
) -> Result<u32, UploadError> {
    let side = pages.side;
    let max = limits.max_texture_dimension_2d;
    if !side.is_multiple_of(PAGE_SIDE_STEP) || side < ATLAS_SIZE || side > max {
        return Err(UploadError::Side { side, max });
    }
    let layers = u64::try_from(pages.pages.len())
        .unwrap_or(u64::MAX)
        .saturating_add(u64::from(RESERVED_LAYERS))
        .saturating_add(u64::from(pages.text_layer))
        .saturating_add(u64::from(pages.chart_layer));
    let max_layers = limits.max_texture_array_layers.min(MAX_ATLAS_LAYERS);
    let Some(layer_count) = u32::try_from(layers).ok().filter(|&n| n <= max_layers) else {
        return Err(UploadError::Layers {
            layers,
            max: max_layers,
        });
    };
    let texels = u64::from(side) * u64::from(side) * layers;
    if texels > MAX_ATLAS_TEXELS {
        return Err(UploadError::Texels { texels });
    }
    for (page, levels) in pages.pages.iter().enumerate() {
        for (level, bytes) in levels.iter().enumerate() {
            let s = u64::from(side >> level);
            let expected = s * s * 4;
            if u64::try_from(bytes.len()).ok() != Some(expected) {
                return Err(UploadError::Level {
                    page,
                    level,
                    len: bytes.len(),
                    expected,
                });
            }
        }
    }
    Ok(layer_count)
}

#[derive(Debug)]
pub(crate) struct AtlasTexture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    side: u32,
    layers: u32,
    levels: u32,
    text_layer: Option<u32>,
    chart_layer: Option<u32>,
    serial: u64,
    chart_set: Option<u64>,
    last_use: std::sync::atomic::AtomicU64,
}

static SERIALS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[cfg(feature = "dev-tools")]
impl Drop for AtlasTexture {
    fn drop(&mut self) {
        if crate::probe::on() {
            crate::probe::discard_first_use(crate::probe::array_key(&self.texture));
        }
    }
}

impl AtlasTexture {
    pub(crate) fn builtin(gpu: &Gpu) -> Self {
        let texture = create(gpu.device(), ATLAS_SIZE, 1, 1);
        crate::upload::write_unpaced(gpu, &square(&texture, 0, 0, ATLAS_SIZE, &build_atlas()));
        Self::of(&texture, ATLAS_SIZE, 1, 1, gpu.queued_use())
    }

    pub(crate) fn create(
        gpu: &Gpu,
        pages: &AtlasPages<'_>,
        layers: u32,
        texture: Option<wgpu::Texture>,
    ) -> Self {
        Self::make(gpu, pages, layers, false, texture)
    }

    pub(crate) fn upload(gpu: &Gpu, pages: &AtlasPages<'_>, layers: u32) -> Self {
        Self::make(gpu, pages, layers, true, None)
    }

    fn make(
        gpu: &Gpu,
        pages: &AtlasPages<'_>,
        layers: u32,
        whole: bool,
        texture: Option<wgpu::Texture>,
    ) -> Self {
        let device = gpu.device();
        let side = pages.side;
        let levels = u32::try_from(MIP_LEVELS).unwrap_or(1);
        #[cfg(feature = "dev-tools")]
        let creating = crate::probe::Span::start();
        let texture = texture.unwrap_or_else(|| create(device, side, layers, levels));
        #[cfg(feature = "dev-tools")]
        let writing = {
            crate::probe::CREATE_US.store(
                crate::probe::us(creating.elapsed()),
                std::sync::atomic::Ordering::Relaxed,
            );
            crate::probe::Span::start()
        };
        let after = RESERVED_LAYERS.saturating_add(u32::try_from(pages.pages.len()).unwrap_or(0));
        let text_layer = pages.text_layer.then_some(after);
        let chart_layer = pages
            .chart_layer
            .then(|| after.saturating_add(u32::from(pages.text_layer)));
        if whole {
            crate::upload::write_unpaced(gpu, &square(&texture, 0, 0, ATLAS_SIZE, &build_atlas()));
            for (layer, page) in (RESERVED_LAYERS..).zip(pages.pages) {
                for (level, bytes) in (0..).zip(page) {
                    #[cfg(feature = "dev-tools")]
                    let p_w = crate::probe::Span::start();
                    crate::upload::write_unpaced(
                        gpu,
                        &square(&texture, layer, level, side >> level, bytes),
                    );
                    #[cfg(feature = "dev-tools")]
                    {
                        use crate::probe::{cmark, us};
                        cmark!("wt", "bytes", i64::try_from(bytes.len()).unwrap_or(-1));
                        cmark!("wt", "level", i64::from(level));
                        cmark!("wt", "call_us", us(p_w.elapsed()));
                    }
                }
            }
            // The device zeroes a level at its first write: one zero texel per level
            // makes that happen now, with the upload.
            for layer in text_layer.into_iter().chain(chart_layer) {
                for level in 0..levels {
                    crate::upload::write_unpaced(gpu, &square(&texture, layer, level, 1, &ZERO));
                }
            }
        }
        #[cfg(feature = "dev-tools")]
        crate::probe::WRITE_US.store(
            crate::probe::us(writing.elapsed()),
            std::sync::atomic::Ordering::Relaxed,
        );
        let mut atlas = Self::of(&texture, side, layers, levels, gpu.queued_use());
        atlas.text_layer = text_layer;
        atlas.chart_layer = chart_layer;
        atlas
    }

    fn of(texture: &wgpu::Texture, side: u32, layers: u32, levels: u32, used: u64) -> Self {
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("atlas"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..wgpu::TextureViewDescriptor::default()
        });
        Self {
            texture: texture.clone(),
            view,
            side,
            layers,
            levels,
            text_layer: None,
            chart_layer: None,
            serial: SERIALS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            chart_set: None,
            last_use: std::sync::atomic::AtomicU64::new(used),
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn mark(&self, number: u64) {
        self.last_use
            .fetch_max(number, std::sync::atomic::Ordering::AcqRel);
    }

    pub(crate) fn last_use(&self) -> u64 {
        self.last_use.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) const fn serial(&self) -> u64 {
        self.serial
    }

    pub(crate) const fn chart_set(&self) -> Option<u64> {
        self.chart_set
    }

    pub(crate) fn set_chart_set(&mut self, set: Option<u64>) {
        self.chart_set = set;
    }

    pub(crate) const fn texture(&self) -> &wgpu::Texture {
        &self.texture
    }

    pub(crate) const fn text_layer(&self) -> Option<u32> {
        self.text_layer
    }

    pub(crate) const fn chart_layer(&self) -> Option<u32> {
        self.chart_layer
    }

    pub(crate) const fn levels(&self) -> u32 {
        self.levels
    }

    pub(crate) const fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    pub(crate) const fn side(&self) -> u32 {
        self.side
    }

    pub(crate) const fn layers(&self) -> u32 {
        self.layers
    }

    pub(crate) fn bytes(&self) -> u64 {
        u64::from(self.layers)
            * (0..self.levels)
                .map(|k| level_bytes(self.side >> k))
                .sum::<u64>()
    }

    pub(crate) fn upload_bytes(&self) -> u64 {
        let padded = |side: u32| {
            let row = u64::from(side) * 4;
            let align = u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            row.div_ceil(align) * align * u64::from(side)
        };
        let skin = (0..self.levels)
            .map(|k| padded(self.side >> k))
            .sum::<u64>();
        let pages = self
            .layers
            .saturating_sub(RESERVED_LAYERS)
            .saturating_sub(u32::from(self.text_layer.is_some()))
            .saturating_sub(u32::from(self.chart_layer.is_some()));
        padded(ATLAS_SIZE) + u64::from(pages) * skin
    }
}

pub(crate) struct AtlasWrites {
    pages: std::sync::Arc<skin_model::PackedPages>,
    builtin: Vec<u8>,
    init: u32,
    init_total: u32,
    kept: [Option<u32>; 2],
    levels: u32,
    page: usize,
    level: usize,
    row: u32,
}

static ZERO: [u8; 4] = [0; 4];

impl AtlasWrites {
    pub(crate) fn new(
        pages: std::sync::Arc<skin_model::PackedPages>,
        atlas: &AtlasTexture,
    ) -> Self {
        let kept = [atlas.text_layer(), atlas.chart_layer()];
        let levels = atlas.levels();
        let kept_count = u32::try_from(kept.iter().flatten().count()).unwrap_or(0);
        Self {
            pages,
            builtin: build_atlas(),
            init: 0,
            init_total: 1 + kept_count * levels,
            kept,
            levels,
            page: 0,
            level: 0,
            row: 0,
        }
    }

    pub(crate) fn written(&self) -> bool {
        self.init >= self.init_total && self.page >= self.pages.pages().len()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn settle(&mut self) {
        let side = self.pages.side();
        while let Some(page) = self.pages.pages().get(self.page) {
            if self.level >= MIP_LEVELS || page.level(self.level).is_none() {
                self.page += 1;
                self.level = 0;
                self.row = 0;
            } else if self.row >= side >> self.level {
                self.level += 1;
                self.row = 0;
            } else {
                return;
            }
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn next_staged(&mut self) -> u64 {
        if self.init < self.init_total {
            return if self.init == 0 {
                crate::text_upload::padded(ATLAS_SIZE) * u64::from(ATLAS_SIZE)
            } else {
                crate::text_upload::padded(1)
            };
        }
        self.settle();
        if self.page >= self.pages.pages().len() {
            return 0;
        }
        let s = self.pages.side() >> self.level;
        let padded = crate::text_upload::padded(s).max(1);
        let rows = (crate::UPLOAD_WRITE / padded)
            .max(1)
            .min(u64::from(s.saturating_sub(self.row)));
        padded * rows
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn write_one(
        &mut self,
        gpu: &Gpu,
        atlas: &AtlasTexture,
        gate: &mut dyn crate::UploadGate,
        payload: crate::Payload,
    ) -> Result<u64, crate::Refused> {
        if self.init < self.init_total {
            let band = if self.init == 0 {
                square(atlas.texture(), 0, 0, ATLAS_SIZE, &self.builtin)
            } else {
                let k = self.init - 1;
                let levels = self.levels.max(1);
                let layer = self
                    .kept
                    .iter()
                    .flatten()
                    .nth(usize::try_from(k / levels).unwrap_or(usize::MAX))
                    .copied()
                    .unwrap_or(0);
                square(atlas.texture(), layer, k % levels, 1, &ZERO)
            };
            let staged = crate::upload::write(gpu, gate, payload, &band)?;
            if self.init == 0 {
                self.builtin = Vec::new();
            }
            self.init += 1;
            return Ok(staged);
        }
        self.settle();
        let side = self.pages.side();
        let Some(bytes) = self
            .pages
            .pages()
            .get(self.page)
            .and_then(|p| p.level(self.level))
        else {
            return Ok(0);
        };
        let s = side >> self.level;
        let padded = crate::text_upload::padded(s).max(1);
        let rows = u32::try_from((crate::UPLOAD_WRITE / padded).max(1))
            .unwrap_or(u32::MAX)
            .min(s.saturating_sub(self.row));
        let stride = usize::try_from(s).unwrap_or(0) * 4;
        let from = usize::try_from(self.row).unwrap_or(0) * stride;
        let to = from + usize::try_from(rows).unwrap_or(0) * stride;
        let layer = RESERVED_LAYERS.saturating_add(u32::try_from(self.page).unwrap_or(u32::MAX));
        let level = u32::try_from(self.level).unwrap_or(0);
        if let Some(texels) = bytes.get(from..to) {
            #[cfg(feature = "dev-tools")]
            let p_w = crate::probe::Span::start();
            crate::upload::write(
                gpu,
                gate,
                payload,
                &crate::upload::Band {
                    texture: atlas.texture(),
                    layer,
                    level,
                    origin: [0, self.row],
                    size: [s, rows],
                    bytes: texels,
                },
            )?;
            #[cfg(feature = "dev-tools")]
            {
                use crate::probe::{cmark, us};
                cmark!("wt", "bytes", i64::try_from(texels.len()).unwrap_or(-1));
                cmark!("wt", "level", i64::from(level));
                cmark!("wt", "call_us", us(p_w.elapsed()));
            }
        }
        self.row += rows;
        self.settle();
        Ok(padded * u64::from(rows))
    }
}

fn level_bytes(side: u32) -> u64 {
    u64::from(side) * u64::from(side) * 4
}

const READ_BACK: wgpu::TextureUsages = if cfg!(test) {
    wgpu::TextureUsages::COPY_SRC
} else {
    wgpu::TextureUsages::empty()
};

fn create(device: &wgpu::Device, side: u32, layers: u32, levels: u32) -> wgpu::Texture {
    device.create_texture(&descriptor(side, layers, levels))
}

pub(crate) fn descriptor(side: u32, layers: u32, levels: u32) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some("atlas"),
        size: wgpu::Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: layers,
        },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | READ_BACK,
        view_formats: &[],
    }
}

fn square<'a>(
    texture: &'a wgpu::Texture,
    layer: u32,
    level: u32,
    side: u32,
    bytes: &'a [u8],
) -> crate::upload::Band<'a> {
    crate::upload::Band {
        texture,
        layer,
        level,
        origin: [0, 0],
        size: [side, side],
        bytes,
    }
}

#[cfg(test)]
mod tests {
    use skin_model::MIP_LEVELS;

    use super::{AtlasPages, PageLevels, UploadError, check_pages};

    fn limits() -> wgpu::Limits {
        wgpu::Limits::default()
    }

    #[test]
    fn checks_come_before_any_allocation() {
        let empty: PageLevels<'_> = [&[]; MIP_LEVELS];
        let all = [empty; 300];
        let some = |side, n: usize| AtlasPages {
            side,
            pages: &all[..n],
            text_layer: false,
            chart_layer: false,
        };
        assert!(matches!(
            check_pages(&some(384, 1), &limits()),
            Err(UploadError::Level { expected, .. }) if expected == 384 * 384 * 4
        ));
        for side in [0, 64, 100, 129, 200, 16_384] {
            assert!(
                matches!(
                    check_pages(&some(side, 1), &limits()),
                    Err(UploadError::Side { side: s, max: 8_192 }) if s == side
                ),
                "side {side}"
            );
        }
        assert!(matches!(
            check_pages(&some(256, 256), &limits()),
            Err(UploadError::Layers {
                layers: 257,
                max: 256
            })
        ));
        let layer = 8_192 * 8_192;
        assert_eq!(4 * layer, super::MAX_ATLAS_TEXELS);
        assert!(matches!(
            check_pages(&some(8_192, 4), &limits()),
            Err(UploadError::Texels { texels }) if texels == 5 * layer
        ));
        assert!(matches!(
            check_pages(&some(8_192, 3), &limits()),
            Err(UploadError::Level {
                page: 0,
                level: 0,
                ..
            })
        ));
        assert!(matches!(
            check_pages(&some(256, 1), &limits()),
            Err(UploadError::Level {
                page: 0,
                level: 0,
                len: 0,
                expected: 262_144
            })
        ));
    }

    #[test]
    fn layers_stop_below_the_pool_bit() {
        let empty: PageLevels<'_> = [&[]; MIP_LEVELS];
        let all = vec![empty; 1 << 15];
        let limits = wgpu::Limits {
            max_texture_array_layers: 1 << 16,
            ..limits()
        };
        let pages = |n: usize| AtlasPages {
            side: 128,
            pages: &all[..n],
            text_layer: false,
            chart_layer: false,
        };
        assert!(matches!(
            check_pages(&pages(1 << 15), &limits),
            Err(UploadError::Layers {
                layers: 32_769,
                max: 32_768
            })
        ));
        assert!(matches!(
            check_pages(&pages((1 << 15) - 1), &limits),
            Err(UploadError::Texels { .. })
        ));
    }

    #[test]
    fn whole_levels_pass() {
        let l0 = vec![0u8; 256 * 256 * 4];
        let l1 = vec![0u8; 128 * 128 * 4];
        let l2 = vec![0u8; 64 * 64 * 4];
        let l3 = vec![0u8; 32 * 32 * 4];
        let short = vec![0u8; 32 * 32 * 4 - 1];
        let page: PageLevels<'_> = [&l0, &l1, &l2, &l3];
        let pages = [page, page];
        let ok = AtlasPages {
            side: 256,
            pages: &pages,
            text_layer: false,
            chart_layer: false,
        };
        assert_eq!(check_pages(&ok, &limits()).unwrap(), 3);
        let bad_page: PageLevels<'_> = [&l0, &l1, &l2, &short];
        let pages = [page, bad_page];
        let bad = AtlasPages {
            side: 256,
            pages: &pages,
            text_layer: false,
            chart_layer: false,
        };
        assert!(matches!(
            check_pages(&bad, &limits()),
            Err(UploadError::Level {
                page: 1,
                level: 3,
                len: 4_095,
                expected: 4_096
            })
        ));
        let none = AtlasPages {
            side: 512,
            pages: &[],
            text_layer: false,
            chart_layer: false,
        };
        assert_eq!(check_pages(&none, &limits()).unwrap(), 1);
    }
}
