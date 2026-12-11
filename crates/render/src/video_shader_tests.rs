use super::pool_shader_tests::{FORMAT, H, W, atlas_of, draw, image};
use super::{Instance, pipelines};
use crate::video::{
    FLAG_VIDEO, FLAG_VIDEO_BT601, FLAG_VIDEO_FULL, MAX_MOVIES, VIDEO_UV, Video, chroma_flags,
    movie_bytes,
};
use skin_model::media::ChromaLocation;

const FW: u32 = 321;
const FH: u32 = 241;

type Frame = [Vec<Vec<u8>>; 3];

fn planes(w: u32, h: u32, [y, u, v]: [u8; 3], edge: [u8; 3]) -> Frame {
    let plane = |w: u32, h: u32, inner: u8, last: u8| -> Vec<Vec<u8>> {
        (0..h)
            .map(|r| {
                (0..w)
                    .map(|c| {
                        if c + 1 == w || r + 1 == h {
                            last
                        } else {
                            inner
                        }
                    })
                    .collect()
            })
            .collect()
    };
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    [
        plane(w, h, y, edge[0]),
        plane(cw, ch, u, edge[1]),
        plane(cw, ch, v, edge[2]),
    ]
}

fn flat(w: u32, h: u32, yuv: [u8; 3]) -> Frame {
    planes(w, h, yuv, yuv)
}

fn write(video: &mut Video, gpu: &crate::Gpu, slot: u32, w: u32, h: u32, frame: &Frame) {
    let whole = video.write_with(gpu, slot, w, h, |sink, [luma, chroma]| {
        let mut at = 0;
        for (p, plane) in frame.iter().enumerate() {
            let pitch = if p == 0 { luma } else { chroma };
            for row in plane {
                if !sink(at, row) {
                    return false;
                }
                at += pitch;
            }
        }
        true
    });
    assert!(whole, "the frame fits slot {slot}'s planes");
}

fn record(video: &mut Video, gpu: &crate::Gpu) {
    let mut encoder = gpu
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    video.record(&mut encoder);
    gpu.queue().submit([encoder.finish()]);
}

fn reference(y: f64, u: f64, v: f64, bt601: bool, full: bool) -> [u8; 3] {
    let (yn, cb, cr) = if full {
        (y / 255.0, (u - 128.0) / 255.0, (v - 128.0) / 255.0)
    } else {
        ((y - 16.0) / 219.0, (u - 128.0) / 224.0, (v - 128.0) / 224.0)
    };
    let (kr, kb) = if bt601 {
        (0.299, 0.114)
    } else {
        (0.2126, 0.0722)
    };
    let r = yn + 2.0 * (1.0 - kr) * cr;
    let b = yn + 2.0 * (1.0 - kb) * cb;
    let g = (yn - kr * r - kb * b) / (1.0 - kr - kb);
    [r, g, b].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn quad(x: f32, uv: [f32; 4], slot: u32, colour: u32) -> (usize, Instance) {
    (
        0,
        Instance {
            rect: [x, 4.0, 40.0, 40.0],
            uv,
            color: [1.0; 4],
            pivot: [0.0, 0.0],
            angle: 0.0,
            flags: FLAG_VIDEO | colour | slot,
        },
    )
}

fn at(pixels: &[u8], x: usize, y: usize) -> [u8; 3] {
    let i = (y * W as usize + x) * 4;
    [pixels[i], pixels[i + 1], pixels[i + 2]]
}

#[track_caller]
fn near(got: [u8; 3], want: [u8; 3], what: &str) {
    let off = got
        .iter()
        .zip(want)
        .map(|(g, w)| g.abs_diff(w))
        .max()
        .unwrap_or(0);
    assert!(off <= 2, "{what}: {got:?} against {want:?}");
}

struct Rig {
    r: crate::Renderer,
    pipes: (
        wgpu::RenderPipeline,
        wgpu::RenderPipeline,
        wgpu::RenderPipeline,
    ),
    bind: wgpu::BindGroup,
    bga: crate::bga::BgaArray,
    video: Video,
}

impl Rig {
    fn new() -> Self {
        let r = crate::test_common::offscreen(64, 64);
        let gpu = r.gpu();
        let (alpha, additive, multiply, bindings) = pipelines(gpu, FORMAT);
        let half = [W as f32 / 2.0, H as f32 / 2.0, 0.0, 0.0];
        gpu.queue()
            .write_buffer(&bindings.projection, 0, bytemuck::cast_slice(&half));
        let atlas = atlas_of(gpu, 256, &[image(256, 0)]);
        let bind = bindings.bind(gpu.device(), &atlas, None);
        let bga = crate::bga::BgaArray::stand_in(gpu, &bindings.bga);
        let video = Video::new(gpu, &bindings.video);
        Self {
            r,
            pipes: (alpha, additive, multiply),
            bind,
            bga,
            video,
        }
    }

    fn reserve(&mut self, slot: u32, w: u32, h: u32) {
        let gpu = self.r.gpu();
        self.video.reserve(gpu, slot, w, h);
    }

    fn write(&mut self, slot: u32, w: u32, h: u32, frame: &Frame) {
        let gpu = self.r.gpu();
        write(&mut self.video, gpu, slot, w, h, frame);
    }

    fn draw(&mut self, quads: &[(usize, Instance)]) -> Vec<u8> {
        let gpu = self.r.gpu();
        record(&mut self.video, gpu);
        let (a, b, c) = &self.pipes;
        draw(
            gpu,
            [a, b, c],
            &self.bind,
            &self.bga.bind,
            &self.video.bind,
            quads,
        )
    }
}

#[test]
fn a_movie_frame_converts_by_its_matrix_and_range_to_its_last_texel() {
    let mut rig = Rig::new();
    rig.reserve(0, FW, FH);
    let (y, u, v) = (180, 90, 200);
    let edge = [60, 170, 70];
    rig.write(0, FW, FH, &planes(FW, FH, [y, u, v], edge));
    let inner = [0.1, 0.1, 0.5, 0.5];
    let x = (FW as f32 - 0.5) / FW as f32;
    let last_column = [x, 0.1, x, 0.5];
    let y_last = (FH as f32 - 0.5) / FH as f32;
    let last_row = [0.1, y_last, 0.5, y_last];
    let colours = [
        (0, false, false),
        (FLAG_VIDEO_BT601, true, false),
        (FLAG_VIDEO_FULL, false, true),
        (FLAG_VIDEO_BT601 | FLAG_VIDEO_FULL, true, true),
    ];
    let mut quads = Vec::new();
    for (i, &(bits, _, _)) in colours.iter().enumerate() {
        quads.push(quad(4.0 + 48.0 * i as f32, inner, 0, bits));
    }
    quads.push(quad(4.0 + 48.0 * 4.0, last_column, 0, 0));
    quads.push(quad(4.0 + 48.0 * 5.0, last_row, 0, 0));
    let pixels = rig.draw(&quads);
    for (i, &(_, bt601, full)) in colours.iter().enumerate() {
        near(
            at(&pixels, 4 + 48 * i + 20, 24),
            reference(y.into(), u.into(), v.into(), bt601, full),
            &format!("bt601 {bt601}, full {full}"),
        );
    }
    let mix = |inner: u8, last: u8| 0.25 * f64::from(inner) + 0.75 * f64::from(last);
    let edge_colour = reference(
        edge[0].into(),
        mix(u, edge[1]),
        mix(v, edge[2]),
        false,
        false,
    );
    near(
        at(&pixels, 4 + 48 * 4 + 20, 24),
        edge_colour,
        "the last column",
    );
    near(
        at(&pixels, 4 + 48 * 5 + 20, 24),
        edge_colour,
        "the last row",
    );
}

#[test]
fn a_movie_keeps_its_frame_across_a_larger_peer_s_admission() {
    let mut rig = Rig::new();
    let first = [81, 90, 240];
    let newest = [145, 54, 34];
    rig.reserve(0, 640, 360);
    rig.write(0, 640, 360, &flat(640, 360, first));
    let shown = |pixels: &[u8]| at(pixels, 24, 24);
    let want = |c: [u8; 3]| reference(c[0].into(), c[1].into(), c[2].into(), false, false);
    let q = [quad(4.0, VIDEO_UV, 0, 0)];
    near(shown(&rig.draw(&q)), want(first), "before the peer");
    rig.write(0, 640, 360, &flat(640, 360, newest));
    rig.reserve(1, 1280, 720);
    near(shown(&rig.draw(&q)), want(newest), "the peer's admission");
    near(shown(&rig.draw(&q)), want(newest), "the frame after");
}

#[test]
fn a_smaller_movie_shows_no_chroma_fringe_beside_a_larger_peer() {
    let mut rig = Rig::new();
    let grey = [126, 128, 128];
    rig.reserve(0, 640, 360);
    rig.reserve(1, 1280, 720);
    rig.write(0, 640, 360, &flat(640, 360, grey));
    rig.write(1, 1280, 720, &flat(1280, 720, [200, 16, 240]));
    let x = 639.5 / 640.0;
    let y = 359.5 / 360.0;
    let pixels = rig.draw(&[
        quad(4.0, [x, 0.1, x, 0.5], 0, 0),
        quad(52.0, [0.1, y, 0.5, y], 0, 0),
        quad(100.0, [x, y, x, y], 0, 0),
    ]);
    let want = reference(grey[0].into(), 128.0, 128.0, false, false);
    near(at(&pixels, 24, 24), want, "the last column");
    near(at(&pixels, 72, 24), want, "the last row");
    near(at(&pixels, 120, 24), want, "the last texel");
}

const BUDGET: u64 = 20 * 1024 * 1024 + 512;

#[test]
fn the_movie_planes_stay_within_the_memory_budget() {
    use skin_model::media::MAX_SIDE;
    use skin_model::movie::MAX_MOVIE_PIXELS;
    let align = u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let over = 2 * align * u64::from(MAX_SIDE) + align;
    let past = |w: u32, h: u32| {
        let (t, u) = movie_bytes(w, h);
        (t + u).saturating_sub(3 * u64::from(w) * u64::from(h))
    };
    for w in 1..=MAX_SIDE {
        for h in [MAX_SIDE - 1, MAX_SIDE] {
            assert!(past(w, h) <= over, "{w}×{h}");
        }
    }
    for w in [1, 2, 255, 256, 257, 511, 512, 513, MAX_SIDE - 1, MAX_SIDE] {
        for h in 1..=MAX_SIDE {
            assert!(past(w, h) <= over, "{w}×{h}");
        }
    }
    let movies = u64::try_from(skin_model::movie::MAX_MOVIES).unwrap();
    assert!(3 * MAX_MOVIE_PIXELS + movies * over <= BUDGET);
    for pair in [
        [(8_192, 256), (256, 8_192)],
        [(1, 8_192), (513, 8_160)],
        [(2_048, 2_048), (1, 1)],
    ] {
        let total: u64 = pair
            .iter()
            .map(|&(w, h)| {
                let (t, u) = movie_bytes(w, h);
                t + u
            })
            .sum();
        assert!(total <= BUDGET, "{pair:?}: {total}");
    }
}

#[test]
fn a_wide_and_a_tall_movie_reserve_their_own_sizes() {
    let mut rig = Rig::new();
    rig.reserve(0, 8_192, 256);
    rig.reserve(1, 256, 8_192);
    let (texels, upload) = rig.video.bytes();
    assert_eq!(texels, 2 * 3 * 1024 * 1024, "the planes' texels");
    assert_eq!(upload, 3 * 1024 * 1024 + 4 * 1024 * 1024, "the uploads");
    assert!(texels + upload <= BUDGET);
    rig.write(0, 8_192, 256, &flat(8_192, 256, [100, 128, 128]));
    rig.write(1, 256, 8_192, &flat(256, 8_192, [100, 128, 128]));
    let pixels = rig.draw(&[quad(4.0, VIDEO_UV, 0, 0), quad(52.0, VIDEO_UV, 1, 0)]);
    let want = reference(100.0, 128.0, 128.0, false, false);
    near(at(&pixels, 24, 24), want, "the wide movie");
    near(at(&pixels, 72, 24), want, "the tall movie");
}

#[test]
fn each_of_four_slots_samples_its_own_planes() {
    let mut rig = Rig::new();
    let movies: [(u32, u32, [u8; 3], [u8; 3]); 4] = [
        (64, 32, [81, 90, 240], [60, 170, 70]),
        (128, 48, [145, 54, 34], [200, 16, 240]),
        (96, 80, [41, 240, 110], [170, 100, 30]),
        (32, 16, [210, 128, 128], [100, 60, 200]),
    ];
    for (slot, &(w, h, inner, edge)) in (0..).zip(&movies) {
        rig.reserve(slot, w, h);
        rig.write(slot, w, h, &planes(w, h, inner, edge));
    }
    let quads: Vec<_> = (0..)
        .zip(&movies)
        .map(|(slot, &(w, h, _, _))| {
            let x = (w as f32 - 0.5) / w as f32;
            let y = (h as f32 - 0.5) / h as f32;
            quad(4.0 + 48.0 * slot as f32, [x, y, x, y], slot, 0)
        })
        .collect();
    let pixels = rig.draw(&quads);
    for (slot, &(_, _, _, edge)) in movies.iter().enumerate() {
        let [y, u, v] = edge.map(f64::from);
        near(
            at(&pixels, 4 + 48 * slot + 20, 24),
            reference(y, u, v, false, false),
            &format!("slot {slot}'s last texel"),
        );
    }
}

#[test]
fn the_pipeline_s_texture_bindings_fit_the_device_limit() {
    let r = crate::test_common::offscreen(64, 64);
    let gpu = r.gpu();
    let sampled: u32 = crate::renderer::sprite_layout_entries()
        .iter()
        .flatten()
        .filter(|e| {
            matches!(e.ty, wgpu::BindingType::Texture { .. })
                && e.visibility.contains(wgpu::ShaderStages::FRAGMENT)
        })
        .map(|e| e.count.map_or(1, std::num::NonZeroU32::get))
        .sum();
    assert_eq!(
        sampled,
        3 + 3 * MAX_MOVIES,
        "the atlas, pool, BGA and planes"
    );
    let limit = gpu.device().limits().max_sampled_textures_per_shader_stage;
    assert!(sampled <= limit, "{sampled} sampled textures over {limit}");
    let (_, refused) = crate::skin_atlas::scoped(gpu.device(), || pipelines(gpu, FORMAT));
    assert!(refused.is_none(), "{refused:?}");
}

fn step_at(c: f64, k: u32, n: u32, (lo, hi): (u8, u8)) -> f64 {
    let last = f64::from(n - 1);
    let c = c.clamp(0.0, last);
    let i = c.floor();
    let f = c - i;
    let at = |j: f64| f64::from(if j < f64::from(k) { lo } else { hi });
    at(i) * (1.0 - f) + at((i + 1.0).min(last)) * f
}

#[test]
fn a_movie_s_chroma_is_read_at_its_frame_s_location() {
    let mut rig = Rig::new();
    let (y, v) = (128_u8, 128_u8);
    let step = (40_u8, 220_u8);
    let sites = [
        ChromaLocation::Left,
        ChromaLocation::Centre,
        ChromaLocation::TopLeft,
        ChromaLocation::Top,
        ChromaLocation::BottomLeft,
        ChromaLocation::Bottom,
    ];
    for (w, h) in [(32_u32, 24_u32), (33, 25)] {
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        for rows in [false, true] {
            let (n, cn) = if rows { (h, ch) } else { (w, cw) };
            let k = cn / 2;
            let u: Vec<Vec<u8>> = (0..ch)
                .map(|r| {
                    (0..cw)
                        .map(|c| {
                            let i = if rows { r } else { c };
                            if i < k { step.0 } else { step.1 }
                        })
                        .collect()
                })
                .collect();
            let frame = [
                vec![vec![y; w as usize]; h as usize],
                u,
                vec![vec![v; cw as usize]; ch as usize],
            ];
            rig.reserve(0, w, h);
            rig.write(0, w, h, &frame);
            let k2 = f64::from(2 * k);
            let along = [
                0.5,
                k2 - 1.5,
                k2 - 0.5,
                k2 + 0.5,
                k2 + 1.5,
                f64::from(n) - 0.5,
            ];
            let mut quads = Vec::new();
            let mut want = Vec::new();
            for (si, &site) in sites.iter().enumerate() {
                let (qx, qy) = site.quarters();
                let shift = f64::from(if rows { qy } else { qx }) / 4.0;
                for (pi, &p) in along.iter().enumerate() {
                    let t = (p / f64::from(n)) as f32;
                    let uv = if rows {
                        [0.5, t, 0.5, t]
                    } else {
                        [t, 0.5, t, 0.5]
                    };
                    let x = 4.0 + 12.0 * (si * along.len() + pi) as f32;
                    quads.push((
                        0,
                        Instance {
                            rect: [x, 4.0, 8.0, 8.0],
                            uv,
                            color: [1.0; 4],
                            pivot: [0.0, 0.0],
                            angle: 0.0,
                            flags: FLAG_VIDEO | chroma_flags(site),
                        },
                    ));
                    let c = p / 2.0 - 0.5 - shift;
                    let u = step_at(c, k, cn, step);
                    want.push((
                        x as usize + 4,
                        site,
                        p,
                        reference(y.into(), u, v.into(), false, false),
                    ));
                }
            }
            let pixels = rig.draw(&quads);
            for (x, site, p, colour) in want {
                near(
                    at(&pixels, x, 8),
                    colour,
                    &format!(
                        "{w}x{h}, {}, {site:?} at {p}",
                        if rows { "rows" } else { "columns" }
                    ),
                );
            }
        }
    }
}
