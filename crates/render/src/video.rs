//! wgpu has no I420 format: a movie's frame is three `R8Unorm` plane textures.

use crate::gpu::Gpu;

pub const FLAG_VIDEO: u32 = 1 << 20;
pub const FLAG_VIDEO_BT601: u32 = 1 << 21;
pub const FLAG_VIDEO_FULL: u32 = 1 << 22;
pub const FLAG_VIDEO_CHROMA_LEFT: u32 = 1 << 23;
pub const FLAG_VIDEO_CHROMA_UP: u32 = 1 << 24;
pub const FLAG_VIDEO_CHROMA_DOWN: u32 = 1 << 25;

#[must_use]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub const fn chroma_flags(chroma: skin_model::media::ChromaLocation) -> u32 {
    let (x, y) = chroma.quarters();
    let left = if x < 0 { FLAG_VIDEO_CHROMA_LEFT } else { 0 };
    let vertical = match y {
        ..0 => FLAG_VIDEO_CHROMA_UP,
        0 => 0,
        1.. => FLAG_VIDEO_CHROMA_DOWN,
    };
    left | vertical
}

pub const MAX_MOVIES: u32 = skin_model::movie::SLOTS as u32;

const PLANES: usize = 3 * skin_model::movie::SLOTS;

pub const VIDEO_UV: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

pub(crate) const GROUP: u32 = 2;

pub(crate) fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("video"),
        entries: &entries(),
    })
}

pub(crate) fn entries() -> [wgpu::BindGroupLayoutEntry; PLANES] {
    let mut binding = 0;
    [(); PLANES].map(|()| {
        let entry = wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        binding += 1;
        entry
    })
}

const fn half(side: u32) -> u32 {
    side.div_ceil(2)
}

const fn aligned(n: u32) -> u32 {
    n.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT
}

pub(crate) const fn movie_bytes(width: u32, height: u32) -> (u64, u64) {
    let (w, h) = (width as u64, height as u64);
    let (cw, ch) = (half(width) as u64, half(height) as u64);
    let texels = w * h + 2 * cw * ch;
    let upload = aligned(width) as u64 * h + 2 * aligned(half(width)) as u64 * ch;
    (texels, upload)
}

fn plane(gpu: &Gpu, label: &str, width: u32, height: u32) -> wgpu::Texture {
    gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

struct Movie {
    y: wgpu::Texture,
    u: wgpu::Texture,
    v: wgpu::Texture,
    width: u32,
    height: u32,
    upload: wgpu::Buffer,
    pitch: [u32; 2],
    copy: bool,
}

impl Movie {
    fn sized(gpu: &Gpu, width: u32, height: u32) -> Self {
        let (width, height) = (width.max(1), height.max(1));
        let (_, bytes) = movie_bytes(width, height);
        Self {
            y: plane(gpu, "video y", width, height),
            u: plane(gpu, "video u", half(width), half(height)),
            v: plane(gpu, "video v", half(width), half(height)),
            width,
            height,
            upload: gpu.device().create_buffer(&wgpu::BufferDescriptor {
                label: Some("video upload"),
                size: bytes,
                usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            pitch: [aligned(width), aligned(half(width))],
            copy: false,
        }
    }
}

pub(crate) struct Video {
    layout: wgpu::BindGroupLayout,
    blank: Movie,
    movies: [Option<Movie>; MAX_MOVIES as usize],
    pub(crate) bind: wgpu::BindGroup,
}

impl Video {
    pub(crate) fn new(gpu: &Gpu, layout: &wgpu::BindGroupLayout) -> Self {
        let blank = Movie::sized(gpu, 1, 1);
        let movies = std::array::from_fn(|_| None);
        let bind = bind(gpu, layout, &blank, &movies);
        Self {
            layout: layout.clone(),
            blank,
            movies,
            bind,
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn reserve(&mut self, gpu: &Gpu, slot: u32, width: u32, height: u32) {
        let Some(m) = self.movies.get_mut(slot as usize) else {
            return;
        };
        *m = Some(Movie::sized(gpu, width, height));
        self.bind = bind(gpu, &self.layout, &self.blank, &self.movies);
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn release(&mut self, gpu: &Gpu, slot: u32) {
        let Some(m) = self.movies.get_mut(slot as usize) else {
            return;
        };
        if m.take().is_some() {
            self.bind = bind(gpu, &self.layout, &self.blank, &self.movies);
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn write_with(
        &mut self,
        gpu: &Gpu,
        slot: u32,
        width: u32,
        height: u32,
        fill: impl FnOnce(&mut dyn FnMut(usize, &[u8]) -> bool, [usize; 2]) -> bool,
    ) -> bool {
        let Some(Some(m)) = self.movies.get_mut(slot as usize) else {
            return false;
        };
        if m.width != width || m.height != height {
            return false;
        }
        let Some(size) = wgpu::BufferSize::new(m.upload.size()) else {
            return false;
        };
        let pitch = [m.pitch[0] as usize, m.pitch[1] as usize];
        let whole = crate::upload::write_buffer_with_unpaced(gpu, &m.upload, 0, size, |sink| {
            fill(sink, pitch)
        });
        if whole {
            m.copy = true;
        }
        whole
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn record(&mut self, encoder: &mut wgpu::CommandEncoder) {
        for m in self.movies.iter_mut().flatten().filter(|m| m.copy) {
            m.copy = false;
            let luma = u64::from(m.pitch[0]) * u64::from(m.height);
            let chroma = u64::from(m.pitch[1]) * u64::from(half(m.height));
            let (cw, ch) = (half(m.width), half(m.height));
            for (texture, offset, pitch, w, h) in [
                (&m.y, 0, m.pitch[0], m.width, m.height),
                (&m.u, luma, m.pitch[1], cw, ch),
                (&m.v, luma + chroma, m.pitch[1], cw, ch),
            ] {
                encoder.copy_buffer_to_texture(
                    wgpu::TexelCopyBufferInfo {
                        buffer: &m.upload,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset,
                            bytes_per_row: Some(pitch),
                            rows_per_image: None,
                        },
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub(crate) fn bytes(&self) -> (u64, u64) {
        let texels = |t: &wgpu::Texture| u64::from(t.width()) * u64::from(t.height());
        self.movies.iter().flatten().fold((0, 0), |(t, u), m| {
            (
                t + texels(&m.y) + texels(&m.u) + texels(&m.v),
                u + m.upload.size(),
            )
        })
    }
}

fn bind(
    gpu: &Gpu,
    layout: &wgpu::BindGroupLayout,
    blank: &Movie,
    movies: &[Option<Movie>; MAX_MOVIES as usize],
) -> wgpu::BindGroup {
    let view = |t: &wgpu::Texture| t.create_view(&wgpu::TextureViewDescriptor::default());
    let views: [wgpu::TextureView; PLANES] = std::array::from_fn(|i| {
        let m = movies.get(i / 3).and_then(Option::as_ref).unwrap_or(blank);
        view([&m.y, &m.u, &m.v].get(i % 3).copied().unwrap_or(&m.y))
    });
    let mut binding = 0;
    let entries = views.each_ref().map(|view| {
        let entry = wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        binding += 1;
        entry
    });
    gpu.device().create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("video"),
        layout,
        entries: &entries,
    })
}
