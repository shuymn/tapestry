use skin_model::chart_image::{ChartCells, Slot};

use super::{
    AtlasPages, AtlasTexture, Instance, PROJECTION_BYTES, extent, pipelines, skin_atlas,
    sprite_pipelines,
};
use crate::chart_pool::{ChartPool, Grid};
use crate::skin_atlas::PageLevels;
use crate::sprite::{FLAG_BASE, FLAG_NEAREST, FLAG_POOL};

const BEFORE_WGSL: &str = r"
// An `Instance`: its pivot and angle share location 3, and its flags hold
// the atlas layer (low 16 bits) and the nearest and base filter bits.
struct Inst {
    @location(0) rect: vec4f,
    @location(1) uv: vec4f,
    @location(2) color: vec4f,
    @location(3) turn: vec3f,
    @location(4) flags: u32,
};
struct VOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
    @location(2) @interpolate(flat) flags: u32,
};
// Half the canvas's size, in canvas pixels.
struct Proj {
    half: vec2f,
    pad: vec2f,
};
@group(0) @binding(0) var atlas: texture_2d_array<f32>;
@group(0) @binding(1) var smooth_samp: sampler;
@group(0) @binding(2) var nearest_samp: sampler;
@group(0) @binding(3) var<uniform> proj: Proj;
@group(1) @binding(0) var bga: texture_2d_array<f32>;

// Canvas pixels (origin top left, y down) to clip space; the viewport places
// the canvas on the target. Each corner turns clockwise on screen by the
// angle about the pivot; an unturned sprite keeps its corners exactly.
@vertex
fn vs(@builtin(vertex_index) vi: u32, i: Inst) -> VOut {
    let c = vec2f(f32(vi & 1u), f32((vi >> 1u) & 1u));
    let placed = i.rect.xy + c * i.rect.zw;
    let d = placed - i.turn.xy;
    let s = sin(i.turn.z);
    let k = cos(i.turn.z);
    let turned = i.turn.xy + vec2f(d.x * k - d.y * s, d.x * s + d.y * k);
    let p = select(turned, placed, i.turn.z == 0.0);
    var o: VOut;
    o.pos = vec4f(p.x / proj.half.x - 1.0, 1.0 - p.y / proj.half.y, 0.0, 1.0);
    o.uv = mix(i.uv.xy, i.uv.zw, c);
    o.color = i.color;
    o.flags = i.flags;
    return o;
}

// The atlas holds premultiplied texels and the colour arrives premultiplied,
// so their product is premultiplied. A skin's page is sampled bilinearly
// between its mip levels, or at the nearest texel of the nearest level with
// the nearest bit, or at the nearest texel of level 0 with the base bit;
// layer 0, the built-in atlas of 128 texels at its top left, is read at its
// nearest level-0 texel by integer texel: its uv, the built-in atlas's own,
// times 128, exact whatever the array's side. The two implicit-derivative
// samples are always taken, so they stay in uniform control flow; the
// base read has an explicit level, which needs no derivatives, so only a
// sprite with the base bit takes it. One result is chosen. A sprite with
// the BGA bit reads the BGA array instead, at level 0 by explicit level:
// bilinear, or at the nearest texel with the nearest bit, and with the key
// bit a pure black texel is transparent.
fn tinted(v: VOut) -> vec4f {
    let layer = i32(v.flags & 0xFFFFu);
    let smoothed = textureSample(atlas, smooth_samp, v.uv, layer);
    let nearest = textureSample(atlas, nearest_samp, v.uv, layer);
    let texel = clamp(vec2i(floor(v.uv * 128.0)), vec2i(0), vec2i(127));
    let builtin = textureLoad(atlas, texel, 0, 0);
    var page = select(smoothed, nearest, (v.flags & 0x10000u) != 0u);
    if (v.flags & 0x20000u) != 0u {
        page = textureSampleLevel(atlas, nearest_samp, v.uv, layer, 0.0);
    }
    var c = select(page, builtin, layer == 0);
    if (v.flags & 0x40000u) != 0u {
        let bs = textureSampleLevel(bga, smooth_samp, v.uv, layer, 0.0);
        let bn = textureSampleLevel(bga, nearest_samp, v.uv, layer, 0.0);
        c = select(bs, bn, (v.flags & 0x10000u) != 0u);
        if (v.flags & 0x80000u) != 0u && all(c.rgb == vec3f(0.0)) {
            c = vec4f(0.0);
        }
    }
    return c * v.color;
}

@fragment
fn fs(v: VOut) -> @location(0) vec4f {
    return tinted(v);
}

// The multiply blend takes the straight colour, texel times tint: the
// premultiplied product divided by its alpha, black where that is 0 (a
// transparent texel's colour is gone; the batch holds no quad of tint
// alpha 0).
@fragment
fn fs_multiply(v: VOut) -> @location(0) vec4f {
    let c = tinted(v);
    return vec4f(select(vec3f(0.0), c.rgb / c.a, c.a > 0.0), c.a);
}
";

pub(super) const W: u32 = 576;
pub(super) const H: u32 = 144;
const QUAD: f32 = 40.0;
const STEP: f32 = 48.0;
pub(super) const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const ATLAS_SIDE: u32 = 256;
const POOL_SIDE: u32 = 512;
const CLEAR: wgpu::Color = wgpu::Color {
    r: 0.25,
    g: 0.5,
    b: 0.75,
    a: 1.0,
};
const MODES: [u32; 3] = [0, FLAG_NEAREST, FLAG_BASE];

fn level(side: u32, z: u32, k: u32) -> Vec<u8> {
    let s = side >> k;
    let c = [30 + 60 * k, 200 - 40 * k - 30 * z, 60 + 50 * z + 10 * k];
    let mut out = Vec::new();
    for _ in 0..s {
        for x in 0..s {
            let dim = (x / 4) % 2 == 1;
            for v in c {
                let v = if dim { v * 6 / 10 } else { v };
                out.push(u8::try_from(v).unwrap());
            }
            out.push(255);
        }
    }
    out
}

pub(super) fn image(side: u32, z: u32) -> Vec<Vec<u8>> {
    (0..4).map(|k| level(side, z, k)).collect()
}

pub(super) fn atlas_of(gpu: &crate::Gpu, side: u32, images: &[Vec<Vec<u8>>]) -> AtlasTexture {
    let pages: Vec<PageLevels<'_>> = images
        .iter()
        .map(|i| [&i[0][..], &i[1][..], &i[2][..], &i[3][..]])
        .collect();
    let pages = AtlasPages {
        side,
        pages: &pages,
        text_layer: false,
        chart_layer: false,
    };
    let layers = skin_atlas::check_pages(&pages, &gpu.device().limits()).unwrap();
    AtlasTexture::upload(gpu, &pages, layers)
}

fn quad(row: usize, col: usize, uv: [f32; 4], layer: u32, flags: u32) -> (usize, Instance) {
    let a = 0.85;
    let [x, y] = [col as f32 * STEP + 4.0, row as f32 * STEP + 4.0];
    (
        row,
        Instance {
            rect: [x, y, QUAD, QUAD],
            uv,
            color: [0.9 * a, 0.8 * a, 0.7 * a, a],
            pivot: [0.0, 0.0],
            angle: 0.0,
            flags: layer | flags,
        },
    )
}

fn quads(sources: &[([f32; 4], u32, u32)]) -> Vec<(usize, Instance)> {
    let mut out = Vec::new();
    for row in 0..3 {
        for (s, &(uv, layer, pool)) in sources.iter().enumerate() {
            for (m, mode) in MODES.into_iter().enumerate() {
                out.push(quad(row, s * 3 + m, uv, layer, mode | pool));
            }
        }
    }
    out
}

pub(super) fn draw(
    gpu: &crate::Gpu,
    pipes: [&wgpu::RenderPipeline; 3],
    bind: &wgpu::BindGroup,
    bga: &wgpu::BindGroup,
    video: &wgpu::BindGroup,
    quads: &[(usize, Instance)],
) -> Vec<u8> {
    let device = gpu.device();
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pool shader"),
        size: extent(W, H),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let instances: Vec<Instance> = quads.iter().map(|&(_, i)| i).collect();
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pool shader"),
        size: (instances.len() * size_of::<Instance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue()
        .write_buffer(&buffer, 0, bytemuck::cast_slice(&instances));
    let row = W * 4;
    let padded =
        row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let out = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pool shader"),
        size: u64::from(padded * H),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder =
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(CLEAR),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..wgpu::RenderPassDescriptor::default()
        });
        pass.set_bind_group(0, bind, &[]);
        pass.set_bind_group(1, bga, &[]);
        pass.set_bind_group(crate::video::GROUP, video, &[]);
        pass.set_vertex_buffer(0, buffer.slice(..));
        for (i, &(blend, _)) in (0..).zip(quads) {
            pass.set_pipeline(pipes[blend]);
            pass.draw(0..4, i..i + 1);
        }
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &out,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(H),
            },
        },
        extent(W, H),
    );
    gpu.queue().submit([encoder.finish()]);
    let slice = out.slice(..);
    slice.map_async(wgpu::MapMode::Read, |m| m.unwrap());
    gpu.device()
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    let data = slice.get_mapped_range().unwrap();
    let mut pixels = Vec::new();
    for y in 0..H as usize {
        let start = y * padded as usize;
        pixels.extend_from_slice(&data[start..start + row as usize]);
    }
    pixels
}

fn centre(pixels: &[u8], row: usize, col: usize) -> [u8; 4] {
    let x = (col as f32 * STEP + 4.0 + QUAD / 2.0) as usize;
    let y = (row as f32 * STEP + 4.0 + QUAD / 2.0) as usize;
    let i = (y * W as usize + x) * 4;
    [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
}

fn largest_difference(a: &[u8], b: &[u8]) -> u8 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap_or(0)
}

#[test]
fn the_pool_samples_as_the_atlas_does_and_the_atlas_is_unchanged() {
    let r = crate::test_common::offscreen(64, 64);
    let gpu = r.gpu();
    let device = gpu.device();
    let (alpha, additive, multiply, bindings) = pipelines(gpu, FORMAT);
    let half = [W as f32 / 2.0, H as f32 / 2.0, 0.0, 0.0];
    gpu.queue()
        .write_buffer(&bindings.projection, 0, bytemuck::cast_slice(&half));

    let atlas = atlas_of(gpu, ATLAS_SIDE, &[image(ATLAS_SIDE, 0)]);
    let pool_images = [image(POOL_SIDE, 1), image(POOL_SIDE, 2)];
    let cells = ChartCells {
        stage: Slot::new([256, 256]),
        ..ChartCells::NONE
    };
    let grid = Grid::of(cells, POOL_SIDE, &device.limits()).unwrap();
    let pool = ChartPool::create(gpu, grid, 2);
    for (z, levels) in (0..).zip(&pool_images) {
        for (k, bytes) in (0..).zip(levels) {
            let s = POOL_SIDE >> k;
            crate::upload::write_unpaced(
                gpu,
                &crate::upload::Band {
                    texture: pool.texture(),
                    layer: z,
                    level: k,
                    origin: [0, 0],
                    size: [s, s],
                    bytes,
                },
            );
        }
    }
    let reference = atlas_of(gpu, POOL_SIDE, &pool_images);
    gpu.queue().submit([]);

    let old_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("before"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(PROJECTION_BYTES),
                },
                count: None,
            },
        ],
    });
    let old_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("before"),
        source: wgpu::ShaderSource::Wgsl(BEFORE_WGSL.into()),
    });
    let (old_alpha, old_additive, old_multiply) = sprite_pipelines(
        device,
        &old_layout,
        &bindings.bga,
        &bindings.video,
        &old_module,
        FORMAT,
    );
    let old_bind = |a: &AtlasTexture| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("before"),
            layout: &old_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(a.view()),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&bindings.smooth),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&bindings.nearest),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: bindings.projection.as_entire_binding(),
                },
            ],
        })
    };
    let now = [&alpha, &additive, &multiply];
    let before = [&old_alpha, &old_additive, &old_multiply];
    let bind = bindings.bind(device, &atlas, Some(pool.view()));
    let bga = crate::bga::BgaArray::stand_in(gpu, &bindings.bga);
    let video = crate::video::Video::new(gpu, &bindings.video);

    let builtin = [0.0, 0.0, 0.3, 0.3];
    let page = [0.1, 0.1, 0.6, 0.6];
    let atlas_quads = quads(&[(builtin, 0, 0), (page, 1, 0)]);
    let drawn = draw(gpu, now, &bind, &bga.bind, &video.bind, &atlas_quads);
    assert!(
        drawn
            == draw(
                gpu,
                before,
                &old_bind(&atlas),
                &bga.bind,
                &video.bind,
                &atlas_quads
            ),
        "atlas quads draw as before"
    );

    let cell = [0.1, 0.1, 0.35, 0.35];
    let pooled = draw(
        gpu,
        now,
        &bind,
        &bga.bind,
        &video.bind,
        &quads(&[(cell, 0, FLAG_POOL), (cell, 1, FLAG_POOL)]),
    );
    let expected = draw(
        gpu,
        before,
        &old_bind(&reference),
        &bga.bind,
        &video.bind,
        &quads(&[(cell, 1, 0), (cell, 2, 0)]),
    );
    let difference = largest_difference(&pooled, &expected);
    println!("largest difference from the pages drawn before: {difference}");
    assert!(difference <= 1, "pool quads differ by {difference}");

    let unflagged = draw(
        gpu,
        now,
        &bind,
        &bga.bind,
        &video.bind,
        &quads(&[(cell, 0, 0), (cell, 1, 0)]),
    );
    assert!(largest_difference(&pooled, &unflagged) > 32);
    for row in 0..3 {
        let at = |col| centre(&pooled, row, col);
        for (a, b) in [(0, 1), (1, 2), (0, 2), (0, 3), (1, 4), (2, 5)] {
            assert_ne!(at(a), at(b), "row {row}, columns {a} and {b}");
        }
    }
}

fn implicit_in_branch(
    f: &wgpu::naga::Function,
    block: &wgpu::naga::Block,
    branch: bool,
    found: &mut Vec<String>,
) {
    use wgpu::naga::{Expression, SampleLevel, Statement};
    for statement in block.iter() {
        match statement {
            Statement::Emit(range) if branch => {
                for h in range.clone() {
                    match &f.expressions[h] {
                        Expression::ImageSample {
                            level: SampleLevel::Auto | SampleLevel::Bias(_),
                            ..
                        }
                        | Expression::Derivative { .. } => found.push(format!("{h:?}")),
                        _ => {}
                    }
                }
            }
            Statement::Block(b) => implicit_in_branch(f, b, branch, found),
            Statement::If { accept, reject, .. } => {
                implicit_in_branch(f, accept, true, found);
                implicit_in_branch(f, reject, true, found);
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                implicit_in_branch(f, body, true, found);
                implicit_in_branch(f, continuing, true, found);
            }
            Statement::Switch { cases, .. } => {
                for c in cases {
                    implicit_in_branch(f, &c.body, true, found);
                }
            }
            _ => {}
        }
    }
}

/// A device may draw an implicit-derivative sample inside a branch as it should, so the
/// drawing alone does not show a sample taken in non-uniform control flow.
#[test]
fn no_implicit_derivative_is_taken_in_a_branch() {
    let module = wgpu::naga::front::wgsl::parse_str(super::SPRITE_WGSL).unwrap();
    let (_, tinted) = module
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("tinted"))
        .unwrap();
    let mut found = Vec::new();
    implicit_in_branch(tinted, &tinted.body, false, &mut found);
    assert!(found.is_empty(), "{found:?}");
    let moved = super::SPRITE_WGSL.replace(
        "textureSampleGrad(pool, smooth_samp, v.uv, layer, gx, gy)",
        "textureSample(pool, smooth_samp, v.uv, layer)",
    );
    assert_ne!(moved, super::SPRITE_WGSL);
    let module = wgpu::naga::front::wgsl::parse_str(&moved).unwrap();
    let (_, tinted) = module
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("tinted"))
        .unwrap();
    implicit_in_branch(tinted, &tinted.body, false, &mut found);
    assert_eq!(found.len(), 1, "{found:?}");
}
