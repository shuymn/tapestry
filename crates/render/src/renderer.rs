#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bms_model::{Chart, Deadline, TimeSource};
use eval::Section;
use skin_model::{
    AtlasId, AtlasLimits, BitmapLines, BuildError, ChartText, DecisionFrame, DecisionLabels,
    DecisionScreen, Layout, PackedPages, ResultFrame, ResultScreen, ScreenKind, Selection,
    SelectionFrame, TextSlots, TextTable, TextTableError,
};
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Dxgi::{DXGI_FRAME_STATISTICS, IDXGISwapChain3};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, SetWaitableTimer,
    TIMER_ALL_ACCESS, WaitForMultipleObjects, WaitForSingleObject,
};

use crate::chart_pool::{ChartPool, Grid, PoolLayout, PoolWriteError};
use crate::decision_labels::{
    self, DecisionMemory, FillStep, LabelRegion, LabelStore, LabelTarget, RowPlan, Settled,
};
use crate::decl::{DeclSkin, Installation, SkinBundle, page_levels, pages_bytes, pages_texels};
use crate::gpu::{self, AdapterChoice, Gpu};
use crate::measure::{FrameStatistics, Presentation};
use crate::pace::Pacer;
use crate::projection::{ClipTable, Projection};
use crate::simple::layout::{HEIGHT, WIDTH};
use crate::simple::{result_screen, text_screen};
use crate::skin_atlas::{self, AtlasPages, AtlasTexture, UploadError};
use crate::staging::{Scissor, Staging};
use crate::text::MenuText;
use crate::text_cache::{Holder, TextCache};
use crate::text_upload::{self, TextReport, TextScratch};
use crate::{
    AttemptInput, Blend, FrameInput, Instance, LoadingFrame, OVERLAY_SPRITES, PlaySkin, SimpleSkin,
    SkinError, Sprite, SpriteBatch,
};

#[path = "retire.rs"]
mod retire;

use retire::{Array, ENTRIES, Filled, Hold, PoolPart, Retirements};
pub use retire::{Class, CpuParts, Destroyed, Destruction, Handoff, HeavyOps, Part};
#[cfg(any(test, feature = "dev-tools"))]
pub use retire::{DestroyRecord, RECORD_LEN};

pub const RETIREMENT_ENTRIES: usize = ENTRIES;

pub const RETAINED_ATLASES: usize = 3 + ENTRIES;

pub const STRIP_SPRITES: usize = 5;

const _: () = assert!(STRIP_SPRITES <= OVERLAY_SPRITES as usize);

pub const RESULT_STRIP_SPRITES: usize = 13;

const _: () = assert!(RESULT_STRIP_SPRITES <= OVERLAY_SPRITES as usize);

fn layout_to_canvas([x, y, w, h]: [f32; 4], skin: &Projection, target: [u32; 2]) -> [f32; 4] {
    let [fx, fy, fw, _] = Projection::fixed(target).viewport();
    let fs = fw / 1_920.0;
    let [sx, sy, sw, _] = skin.viewport();
    let [hw, _] = skin.half();
    let ss = (sw / (2.0 * hw)).max(f32::MIN_POSITIVE);
    [
        (fx + x * fs - sx) / ss,
        (fy + y * fs - sy) / ss,
        w * fs / ss,
        h * fs / ss,
    ]
}

fn placed_strip<const N: usize>(
    strip: &[Sprite],
    projection: &Projection,
    target: [u32; 2],
) -> ([Sprite; N], usize) {
    let mut placed = [Sprite::default(); N];
    let mut n = 0;
    for (out, s) in placed.iter_mut().zip(strip) {
        *out = Sprite {
            rect: layout_to_canvas(s.rect, projection, target),
            ..*s
        };
        n += 1;
    }
    (placed, n)
}

static RENDERERS: AtomicU64 = AtomicU64::new(0);

pub const MAX_SPRITES: usize = 8_192;

pub const SHARED_TEXELS: u64 = 896 << 20;

const _: () = assert!(SHARED_TEXELS >= 2 * skin_model::MAX_ATLAS_TEXELS);

pub const VM_TEXELS: u64 = 16 << 20;

const KINDS: [ScreenKind; 4] = [
    ScreenKind::Play,
    ScreenKind::Selection,
    ScreenKind::Decision,
    ScreenKind::Result,
];

fn charge_of(bundle: &SkinBundle) -> u64 {
    let vm = if bundle.keeps_vm() { VM_TEXELS } else { 0 };
    bundle.atlas_texels().saturating_add(vm)
}

const _: () = assert!(crate::atlas::ATLAS_SIZE == 128);

const SPRITE_WGSL: &str = r"
// An `Instance`: its pivot and angle share location 3, and its flags hold
// the layer (low 15 bits), the pool bit (bit 15), the nearest and base
// filter bits (16, 17), the BGA bit (18), the key bit (19), and the video
// bit (20) with the movie's matrix (21: BT.601, else BT.709) and range
// (22: full, else limited).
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
@group(0) @binding(4) var pool: texture_2d_array<f32>;
@group(1) @binding(0) var bga: texture_2d_array<f32>;
@group(2) @binding(0) var video_y0: texture_2d<f32>;
@group(2) @binding(1) var video_u0: texture_2d<f32>;
@group(2) @binding(2) var video_v0: texture_2d<f32>;
@group(2) @binding(3) var video_y1: texture_2d<f32>;
@group(2) @binding(4) var video_u1: texture_2d<f32>;
@group(2) @binding(5) var video_v1: texture_2d<f32>;
@group(2) @binding(6) var video_y2: texture_2d<f32>;
@group(2) @binding(7) var video_u2: texture_2d<f32>;
@group(2) @binding(8) var video_v2: texture_2d<f32>;
@group(2) @binding(9) var video_y3: texture_2d<f32>;
@group(2) @binding(10) var video_u3: texture_2d<f32>;
@group(2) @binding(11) var video_v3: texture_2d<f32>;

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
// bit a pure black texel is transparent. A sprite with the video bit
// reads its movie's (the layer's slot) Y, U and V planes bilinearly at
// level 0 and converts them by the movie's matrix and range to opaque
// R'G'B' (limited range expanded from 16-235 luma and 16-240 chroma, full
// range read as is). Each plane is the movie's own size, so its edge
// clamps to its own texels; a chroma plane's uv is scaled by its luma
// width over twice its own, the half of an odd side rounded up.
//
// A quad with the pool bit samples the chart-image pool instead, by the
// same filters, never the built-in read (its layer 0 holds ordinary
// images). Its gradients are taken first, in uniform control flow, and
// its samples take them explicitly inside the branch, so the atlas's
// samples and their results stay as they are.
fn tinted(v: VOut) -> vec4f {
    let gx = dpdx(v.uv);
    let gy = dpdy(v.uv);
    let layer = i32(v.flags & 0x7FFFu);
    let pooled = (v.flags & 0x8000u) != 0u;
    let smoothed = textureSample(atlas, smooth_samp, v.uv, layer);
    let nearest = textureSample(atlas, nearest_samp, v.uv, layer);
    let texel = clamp(vec2i(floor(v.uv * 128.0)), vec2i(0), vec2i(127));
    let builtin = textureLoad(atlas, texel, 0, 0);
    var page = select(smoothed, nearest, (v.flags & 0x10000u) != 0u);
    if (v.flags & 0x20000u) != 0u {
        page = textureSampleLevel(atlas, nearest_samp, v.uv, layer, 0.0);
    }
    var c = select(page, builtin, layer == 0 && !pooled);
    if pooled {
        if (v.flags & 0x20000u) != 0u {
            c = textureSampleLevel(pool, nearest_samp, v.uv, layer, 0.0);
        } else if (v.flags & 0x10000u) != 0u {
            c = textureSampleGrad(pool, nearest_samp, v.uv, layer, gx, gy);
        } else {
            c = textureSampleGrad(pool, smooth_samp, v.uv, layer, gx, gy);
        }
    }
    if (v.flags & 0x40000u) != 0u {
        let bs = textureSampleLevel(bga, smooth_samp, v.uv, layer, 0.0);
        let bn = textureSampleLevel(bga, nearest_samp, v.uv, layer, 0.0);
        c = select(bs, bn, (v.flags & 0x10000u) != 0u);
        if (v.flags & 0x80000u) != 0u && all(c.rgb == vec3f(0.0)) {
            c = vec4f(0.0);
        }
    }
    if (v.flags & 0x100000u) != 0u {
        c = movie(v.uv, layer, v.flags);
    }
    return c * v.color;
}

// A movie's raw Y, U and V at luma `uv` from its planes `y`, `u` and `v`,
// its chroma samples sited `shift` chroma samples from the centred ones.
fn yuv(y: texture_2d<f32>, u: texture_2d<f32>, v: texture_2d<f32>, uv: vec2f, shift: vec2f) -> vec3f {
    let cuv = (uv * vec2f(textureDimensions(y)) / 2.0 - shift) / vec2f(textureDimensions(u));
    return vec3f(
        textureSampleLevel(y, smooth_samp, uv, 0.0).r,
        textureSampleLevel(u, smooth_samp, cuv, 0.0).r,
        textureSampleLevel(v, smooth_samp, cuv, 0.0).r,
    );
}

// A movie's texel: Y'CbCr by its matrix and range to opaque R'G'B'.
fn movie(uv: vec2f, layer: i32, flags: u32) -> vec4f {
    // The frame's chroma location: a quarter sample left, up or down.
    var shift = vec2f(0.0);
    if (flags & 0x800000u) != 0u {
        shift.x = -0.25;
    }
    if (flags & 0x1000000u) != 0u {
        shift.y = -0.25;
    } else if (flags & 0x2000000u) != 0u {
        shift.y = 0.25;
    }
    var s = yuv(video_y0, video_u0, video_v0, uv, shift);
    if layer == 1 {
        s = yuv(video_y1, video_u1, video_v1, uv, shift);
    } else if layer == 2 {
        s = yuv(video_y2, video_u2, video_v2, uv, shift);
    } else if layer == 3 {
        s = yuv(video_y3, video_u3, video_v3, uv, shift);
    }
    let y0 = s.x;
    let u0 = s.y;
    let v0 = s.z;
    var y = (y0 * 255.0 - 16.0) / 219.0;
    var cb = (u0 * 255.0 - 128.0) / 224.0;
    var cr = (v0 * 255.0 - 128.0) / 224.0;
    if (flags & 0x400000u) != 0u {
        y = y0;
        cb = (u0 * 255.0 - 128.0) / 255.0;
        cr = (v0 * 255.0 - 128.0) / 255.0;
    }
    var kr = 0.2126;
    var kb = 0.0722;
    if (flags & 0x200000u) != 0u {
        kr = 0.299;
        kb = 0.114;
    }
    let r = y + 2.0 * (1.0 - kr) * cr;
    let b = y + 2.0 * (1.0 - kb) * cb;
    let g = (y - kr * r - kb * b) / (1.0 - kr - kb);
    return vec4f(clamp(vec3f(r, g, b), vec3f(0.0), vec3f(1.0)), 1.0);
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

pub enum Target {
    Window {
        window: wgpu::SurfaceTarget<'static>,
        width: u32,
        height: u32,
    },
    Offscreen {
        width: u32,
        height: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadingTextKey {
    installation: u64,
    device: u64,
    resources: u64,
}

struct LoadingUpload {
    on: LoadingOn,
    key: LoadingTextKey,
    lifetime: u64,
    revision: u64,
    which: TextSlots,
    upload: Option<text_upload::TextUpload>,
    owed: Option<(Vec<skin_model::TextRequest>, usize)>,
    bitmap: BitmapLines,
}

impl LoadingUpload {
    fn bytes(&self) -> u64 {
        let placed = self
            .upload
            .as_ref()
            .map_or(0, text_upload::TextUpload::bytes);
        u64::try_from(size_of::<Self>() + self.bitmap.heap_bytes())
            .unwrap_or(u64::MAX)
            .saturating_add(placed)
    }

    fn written(&self) -> bool {
        self.owed.is_none()
            && self
                .upload
                .as_ref()
                .is_none_or(text_upload::TextUpload::written)
    }
}

#[derive(Debug)]
pub struct TextDone {
    pub lifetime: u64,
    pub revision: u64,
    pub result: Result<(), TextFault>,
}

#[derive(Debug)]
pub enum TextFault {
    Prepare(RenderError),
    Install(LoadingTextError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LoadingTextError {
    #[error("the loading text belongs to another installation or its replaced resources")]
    Stale,
    #[error("the loading text belongs to another loading lifetime")]
    Lifetime,
    #[error("the loading text's revision {revision} is older than the installed {installed}")]
    Older { installed: u64, revision: u64 },
    #[error(transparent)]
    Table(#[from] TextTableError),
}

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("adapter")]
    Adapter(#[source] wgpu::RequestAdapterError),
    #[error("adapter: no WARP adapter among {names:?}")]
    NoSoftwareAdapter { names: Vec<String> },
    #[cfg(feature = "dev-tools")]
    #[error("adapter: hardware was asked for, and the adapter is a CPU adapter: {name}")]
    CpuAdapter { name: String },
    #[error("device")]
    Device(#[source] wgpu::RequestDeviceError),
    #[error("device")]
    Poll(#[source] wgpu::PollError),
    #[error("surface")]
    Surface(#[source] wgpu::CreateSurfaceError),
    #[error("surface: unsupported by the adapter")]
    SurfaceUnsupported,
    #[error("skin")]
    Skin(#[source] SkinError),
    #[error("skin build")]
    Build(#[source] BuildError),
    #[error("atlas")]
    Atlas(#[source] UploadError),
    #[error("device lost")]
    DeviceLost,
    #[error("chart images: no play installation keeps a chart layer")]
    NoChartLayer,
    #[error("chart images: the {which:?} image does not fit its slot")]
    ChartImage {
        which: skin_model::chart_image::ChartImage,
    },
    #[error("chart images: the installation changed during the write")]
    ChartChanged,
    #[error("loading: the staging asked for is not staged")]
    NotStaged,
    #[error("capacity: {sprites} sprites, past the device's {max} bytes")]
    Capacity { sprites: u32, max: u64 },
    #[error("surface lost")]
    SurfaceLost,
    #[error("surface: the window has no client area")]
    NoArea,
    #[error("surface: configure refused")]
    SurfaceConfigure {
        retryable: bool,
        #[source]
        source: wgpu::Error,
    },
    #[error("surface: configure refused: the device was lost")]
    ConfigureDeviceLost,
    #[error("text")]
    Text(#[source] glyphon::RenderError),
    #[error("text: made for another renderer")]
    OtherRenderersText,
    #[error(transparent)]
    TextPrepare(#[from] crate::text::TextError),
    #[error("the installation of request {request} is superseded by request {newer}")]
    Superseded { request: u64, newer: u64 },
    #[error("the {kind} skin needs {needed} texels with the other screens' skins, past {limit}")]
    Admission {
        kind: ScreenKind,
        needed: u64,
        limit: u64,
    },
    #[error("the result skin is disabled for this run")]
    ResultDisabled,
    #[error("the decision labels need {needed} rows of a {band}-row band")]
    LabelRegion { needed: u64, band: u32 },
    #[error("the {kind} screen has no pages-only installation")]
    PagesKind { kind: ScreenKind },
    #[error("the {kind} staging found no free retirement entry")]
    ListFull { kind: ScreenKind },
    #[error("the {kind} staging waits for room an array's residency in flight holds")]
    RoomPending { kind: ScreenKind },
}

impl RenderError {
    #[must_use]
    pub fn surface_configure(source: wgpu::Error) -> Self {
        Self::SurfaceConfigure {
            retryable: crate::configure::retryable(&source),
            source,
        }
    }

    #[must_use]
    pub const fn is_retryable_configure(&self) -> bool {
        matches!(
            self,
            Self::SurfaceConfigure {
                retryable: true,
                ..
            } | Self::ConfigureDeviceLost
                | Self::NoArea
        )
    }

    #[must_use]
    pub const fn is_refusal(&self) -> bool {
        match self {
            Self::Skin(_)
            | Self::Capacity { .. }
            | Self::Superseded { .. }
            | Self::Admission { .. }
            | Self::ResultDisabled
            | Self::PagesKind { .. }
            | Self::ListFull { .. }
            | Self::RoomPending { .. }
            | Self::NotStaged
            | Self::LabelRegion { .. }
            | Self::ChartImage { .. } => true,
            Self::Atlas(UploadError::Device(e)) => matches!(
                e,
                wgpu::Error::OutOfMemory { .. } | wgpu::Error::Validation { .. }
            ),
            Self::Atlas(_) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadingOn {
    Installed,
    Staged(PreparedToken),
}

#[cfg(feature = "dev-tools")]
fn selection_frame(on: Draw, slot: bool) -> bool {
    matches!(on, Draw::Slot(i) if slot && Renderer::screen(ScreenKind::Selection) == Some(i))
}

#[derive(Clone, Copy, Debug)]
enum Draw {
    Play,
    Slot(usize),
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartTarget {
    Committed,
    Staged(PreparedToken),
}

#[derive(Debug)]
pub struct ChartUpload {
    target: ChartTarget,
    result: Option<(ResultChartTarget, u64)>,
    key: skin_model::chart_image::ChartKey,
    at: u32,
    side: u32,
    uvs: [Option<skin_model::chart_image::ChartUv>; 3],
    image: usize,
    level: usize,
    row: u32,
}

impl ChartUpload {
    #[must_use]
    pub const fn target(&self) -> ChartTarget {
        self.target
    }

    #[must_use]
    pub const fn written(&self) -> bool {
        self.image >= 3
    }

    fn settle(&mut self, images: [Option<&skin_model::chart_image::Fitted>; 3]) {
        use skin_model::chart_image::ChartImage;
        while self.image < 3 {
            let image = images.get(self.image).copied().flatten();
            let slot = ChartImage::ALL
                .get(self.image)
                .and_then(|which| which.slot(self.side));
            let size = image.and_then(|f| f.levels().get(self.level).and(f.level_size(self.level)));
            match (slot, size) {
                (Some(_), Some([_, h])) if self.row < h => return,
                (Some(_), Some(_)) => {
                    self.level += 1;
                    self.row = 0;
                }
                _ => {
                    self.image += 1;
                    self.level = 0;
                    self.row = 0;
                }
            }
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn write(
        &mut self,
        gpu: &Gpu,
        texture: &wgpu::Texture,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
        gate: &mut dyn crate::UploadGate,
    ) -> Result<u64, crate::Refused> {
        use skin_model::chart_image::ChartImage;
        self.settle(images);
        let image = images.get(self.image).copied().flatten();
        let origin = ChartImage::ALL
            .get(self.image)
            .and_then(|which| which.slot(self.side))
            .map(|(origin, _)| origin);
        let (Some(f), Some(origin)) = (image, origin) else {
            return Ok(0);
        };
        let (Some(bytes), Some([w, h])) = (f.levels().get(self.level), f.level_size(self.level))
        else {
            return Ok(0);
        };
        let padded = crate::text_upload::padded(w).max(1);
        let rows = u32::try_from((crate::UPLOAD_WRITE / padded).max(1))
            .unwrap_or(u32::MAX)
            .min(h.saturating_sub(self.row));
        let stride = usize::try_from(w).unwrap_or(0) * 4;
        let from = usize::try_from(self.row).unwrap_or(0) * stride;
        let to = from + usize::try_from(rows).unwrap_or(0) * stride;
        let k = u32::try_from(self.level).unwrap_or(0);
        let [x, y] = origin.map(|o| o >> k);
        let mut staged = 0;
        let payload = if self.result.is_some() {
            crate::Payload::Staging
        } else {
            crate::Payload::Chart
        };
        if let Some(texels) = bytes.get(from..to) {
            staged = crate::upload::write(
                gpu,
                gate,
                payload,
                &crate::upload::Band {
                    texture,
                    layer: self.at,
                    level: k,
                    origin: [x, y + self.row],
                    size: [w, rows],
                    bytes: texels,
                },
            )?;
        }
        self.row += rows;
        self.settle(images);
        Ok(staged)
    }
}

#[derive(Debug)]
pub enum ResultChartBegin {
    Done(skin_model::chart_image::ChartTable),
    Begun(ChartUpload),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultChartTarget {
    Staged(PreparedToken),
    Committed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartOutcome {
    Absent,
    Unavailable,
    NoTarget,
}

impl RenderError {
    #[must_use]
    pub const fn chart_outcome(&self) -> ChartOutcome {
        match self {
            Self::ChartImage { .. } | Self::Atlas(_) => ChartOutcome::Absent,
            Self::NoChartLayer => ChartOutcome::NoTarget,
            _ => ChartOutcome::Unavailable,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreparedToken {
    pub request: u64,
    pub device: u64,
    pub kind: ScreenKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommitError {
    #[error("no installation is staged")]
    NothingStaged,
    #[error("the staged installation answers request {staged}, not {asked}")]
    Request { staged: u64, asked: u64 },
    #[error("the staged installation is for the {staged} screen, not the {asked} screen")]
    Kind {
        staged: ScreenKind,
        asked: ScreenKind,
    },
    #[error("the installation was staged on another device")]
    Device,
    #[error("request {asked} is not newer than request {committed}, committed")]
    Superseded { committed: u64, asked: u64 },
    #[error("the result skin is disabled for this run")]
    ResultDisabled,
}

#[derive(Clone, Copy, Debug)]
struct PublishedChart {
    key: skin_model::chart_image::ChartKey,
    table: skin_model::chart_image::ChartTable,
}

struct Resources {
    id: u64,
    atlas: AtlasTexture,
    atlas_bind: wgpu::BindGroup,
    staging: Staging,
    instances: wgpu::Buffer,
    text_cache: TextCache,
    labels: Option<LabelRegion>,
}

struct PagesRes {
    pages: Arc<PackedPages>,
    atlas: AtlasTexture,
    atlas_bind: wgpu::BindGroup,
    text_cache: TextCache,
}

#[cfg(feature = "dev-tools")]
impl Renderer {
    fn drawn_atlas(&self, on: Draw) -> &AtlasTexture {
        match on {
            Draw::Play => &self.atlas,
            Draw::Slot(i) => self
                .screens
                .get(i)
                .and_then(Option::as_ref)
                .map_or(&self.atlas, |s| &s.resources.atlas),
            Draw::Pending => match &self.pending {
                Some(Pending {
                    res: PendingRes::Own(r),
                    ..
                }) => &r.atlas,
                _ => &self.atlas,
            },
        }
    }

    fn probe_after_submit(
        &self,
        first: Option<(u64, u8)>,
        submit: Duration,
        cpu: Duration,
        submitted: Instant,
    ) {
        use crate::probe::{POST, mark, mem, us};
        if let Some((key, caller)) = first {
            crate::probe::end_first_use(key);
            mark("fu:caller", i64::from(caller));
            mark("fu:submit_us", us(submit));
            mark("fu:cpu_us", us(cpu));
            crate::probe::arm_post(3);
            if crate::probe::in_play() {
                mark("fu:in_play", 1);
            } else {
                crate::probe::own(|| {
                    self.gpu.queue().on_submitted_work_done(move || {
                        mark("fu:gpu_done_us", us(submitted.elapsed()));
                    });
                });
            }
        }
        if crate::probe::count_down(&POST) {
            mark("pd:submit_us", us(submit));
            mem(self.gpu.device(), "pd:l", "pd:n", "pd:r");
        }
    }
}

enum PendingRes {
    Installed,
    Layout {
        staging: Box<Staging>,
        instances: wgpu::Buffer,
        bind: Option<wgpu::BindGroup>,
    },
    Own(Box<Resources>),
    Pages(Option<Box<PagesRes>>),
}

struct Slot {
    installation: Installation,
    resources: Resources,
    text: Holder,
}

struct Pending {
    token: PreparedToken,
    skin: Option<DeclSkin>,
    pages: Option<Arc<PackedPages>>,
    res: PendingRes,
    text: Holder,
    loading: Holder,
    chart: Option<skin_model::chart_image::ChartTable>,
    pool: Option<StagedPool>,
    entry: Option<usize>,
    writes: Option<skin_atlas::AtlasWrites>,
    text_up: Option<StagingText>,
}

impl Pending {
    const fn stepping(&self) -> bool {
        self.writes.is_some() || self.text_up.is_some()
    }
}

struct StagingText {
    requests: Vec<skin_model::TextRequest>,
    slots: usize,
    upload: Option<text_upload::TextUpload>,
}

struct ResultTextUp {
    bundle: Option<Arc<SkinBundle>>,
    own: Option<PreparedToken>,
    requests: Vec<skin_model::TextRequest>,
    slots: usize,
    upload: Option<text_upload::TextUpload>,
    done: Option<Result<Option<(TextTable, Holder)>, RenderError>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResultTextStep {
    Stepped,
    Again,
    Ended,
    Deferred,
}

enum StagingTextStep {
    Stepped,
    Finished,
    Failed,
    Waiting,
    Deferred,
}

struct SelectionTextUp {
    bundle: Arc<SkinBundle>,
    target: [u32; 2],
    texts: Vec<skin_model::TextRequest>,
    rows: Vec<skin_model::TextRequest>,
    texts_done: Option<(TextTable, Holder)>,
    upload: Option<text_upload::TextUpload>,
    done: Option<Result<(TextTable, TextTable, Holder), RenderError>>,
}

enum ChartBand {
    Stepped,
    Deferred,
    Ended(Result<skin_model::chart_image::ChartTable, RenderError>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AtlasStep {
    Stepped,
    Nothing,
}

fn atlas_writes(
    gpu: &Gpu,
    atlas: &AtlasTexture,
    writes: &mut skin_atlas::AtlasWrites,
    gate: &mut dyn crate::UploadGate,
    payload: crate::Payload,
    mut spent: impl FnMut() -> bool,
) -> (u64, u64) {
    let (mut n, mut staged) = (0_u64, 0_u64);
    loop {
        if n > 0
            && (writes.written()
                || spent()
                || staged.saturating_add(writes.next_staged()) > crate::UPLOAD_STEP)
        {
            break;
        }
        match writes.write_one(gpu, atlas, gate, payload) {
            Ok(0) | Err(_) => break,
            Ok(b) => {
                n += 1;
                staged = staged.saturating_add(b);
            }
        }
    }
    (n, staged)
}

struct StagedPool {
    grid: Option<Grid>,
    pool: Option<ChartPool>,
    owed: bool,
    decided: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reclaim {
    Fits,
    Destroy,
    Reduce(u32),
    ReleaseResult,
    Refused(u64),
    Wait,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EarlyRoom {
    Fits,
    Wait,
    Release,
    Refused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Admission {
    pub committed: [u64; 4],
    pub candidate: Option<(ScreenKind, u64)>,
    pub firm: u64,
    pub pool: u64,
    pub filled: u64,
    pub retired_pool: u64,
    pub held: u64,
}

impl Admission {
    #[must_use]
    pub const fn charge(&self, kind: ScreenKind) -> u64 {
        let [play, selection, decision, result] = self.committed;
        match kind {
            ScreenKind::Play => play,
            ScreenKind::Selection => selection,
            ScreenKind::Decision => decision,
            ScreenKind::Result => result,
        }
    }

    #[must_use]
    pub const fn committed_total(&self) -> u64 {
        let [play, selection, decision, result] = self.committed;
        play.saturating_add(selection)
            .saturating_add(decision)
            .saturating_add(result)
    }

    #[must_use]
    pub const fn total(&self) -> u64 {
        self.committed_total()
            .saturating_add(self.pool)
            .saturating_add(self.filled)
            .saturating_add(self.held)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryWitness {
    pub committed_cpu: u64,
    pub staged_cpu: u64,
    pub atlas: u64,
    pub staged_atlas: u64,
    pub upload: u64,
    pub batch: u64,
    pub staged_batch: u64,
    pub attempt: u64,
    pub staged_attempt: u64,
    pub loading: u64,
    pub staged_loading: u64,
    pub staged_text: u64,
    pub default_font: u64,
    pub text_scratch: u64,
    pub text_mask: u64,
    pub text_upload: u64,
    pub text_cache: u64,
    pub staged_text_cache: u64,
    pub selection_text: u64,
    pub selection_state: u64,
    pub shared_cpu: u64,
    pub result_cpu: u64,
    pub result_batch: u64,
    pub result_atlas: u64,
    pub result_text: u64,
    pub pages_upload: u64,
    pub result_loading: u64,
    pub retired: u64,
    pub retired_pool: u64,
    pub decision_labels: u64,
    pub decision_staged: u64,
    pub held: u64,
    pub decision_text_mask: u64,
    pub decision_upload: u64,
}

impl MemoryWitness {
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.committed_cpu
            .saturating_add(self.staged_cpu)
            .saturating_add(self.atlas)
            .saturating_add(self.staged_atlas)
            .saturating_add(self.upload)
            .saturating_add(self.batch)
            .saturating_add(self.staged_batch)
            .saturating_add(self.attempt)
            .saturating_add(self.staged_attempt)
            .saturating_add(self.loading)
            .saturating_add(self.staged_loading)
            .saturating_add(self.staged_text)
            .saturating_add(self.default_font)
            .saturating_add(self.text_scratch)
            .saturating_add(self.text_mask)
            .saturating_add(self.text_upload)
            .saturating_add(self.text_cache)
            .saturating_add(self.staged_text_cache)
            .saturating_add(self.selection_text)
            .saturating_add(self.selection_state)
            .saturating_add(self.shared_cpu)
            .saturating_add(self.result_cpu)
            .saturating_add(self.result_atlas)
            .saturating_add(self.result_batch)
            .saturating_add(self.result_text)
            .saturating_add(self.result_loading)
            .saturating_add(self.pages_upload)
            .saturating_add(self.retired)
            .saturating_add(self.retired_pool)
            .saturating_add(self.decision_labels)
            .saturating_add(self.decision_staged)
            .saturating_add(self.decision_text_mask)
            .saturating_add(self.decision_upload)
            .saturating_add(self.held)
    }

    #[must_use]
    pub const fn with_decision(self, d: DecisionMemory) -> Self {
        Self {
            decision_labels: d.labels,
            decision_staged: d.staged,
            decision_text_mask: d.text_mask,
            decision_upload: d.upload,
            ..self
        }
    }
}

#[cfg(feature = "dev-tools")]
thread_local! {
    static BUILD_START: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

#[cfg(feature = "dev-tools")]
pub fn take_build_start() -> Option<Instant> {
    BUILD_START.with(std::cell::Cell::take)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameTiming {
    pub cpu: Duration,
    pub sprites: usize,
    pub dropped: u32,
    pub outcome: FrameOutcome,
    pub present_count: Option<u32>,
    pub movies: [bool; skin_model::movie::SLOTS],
}

impl FrameTiming {
    #[must_use]
    pub const fn presented(&self) -> bool {
        matches!(self.outcome, FrameOutcome::Shown)
    }

    /// `Queue::present` reports nothing: DXGI's present count, read after it,
    /// is what says a window's frame was presented.
    #[must_use]
    pub fn confirmed(&self) -> bool {
        self.presented() && self.present_count.is_some_and(|n| n > 0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameOutcome {
    Shown,
    Invisible,
    Retry,
    NotBuilt,
}

impl FrameOutcome {
    #[must_use]
    pub const fn counts(self) -> bool {
        matches!(self, Self::Shown | Self::Invisible)
    }
}

enum Acquisition {
    Image(wgpu::SurfaceTexture),
    Skip {
        outcome: FrameOutcome,
        reconfigure: bool,
    },
    Lost,
}

fn acquisition(current: wgpu::CurrentSurfaceTexture) -> Acquisition {
    match current {
        wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
            Acquisition::Image(t)
        }
        wgpu::CurrentSurfaceTexture::Timeout => Acquisition::Skip {
            outcome: FrameOutcome::Retry,
            reconfigure: false,
        },
        wgpu::CurrentSurfaceTexture::Occluded => Acquisition::Skip {
            outcome: FrameOutcome::Invisible,
            reconfigure: false,
        },
        wgpu::CurrentSurfaceTexture::Outdated => Acquisition::Skip {
            outcome: FrameOutcome::Retry,
            reconfigure: true,
        },
        wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Validation => {
            Acquisition::Lost
        }
    }
}

fn offscreen_skip<I>(pacer: &mut Pacer<I>, wait: impl FnOnce(&I) -> bool) -> Option<FrameOutcome> {
    (!pacer.admit(wait)).then_some(FrameOutcome::Retry)
}

struct Window {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    /// A raw handle value, so the renderer stays `Send`.
    waitable: Option<usize>,
    chain: Option<IDXGISwapChain3>,
    #[cfg(feature = "dev-tools")]
    copy_src: bool,
}

impl Window {
    fn configure(&mut self, gpu: &crate::Gpu) -> Result<(), RenderError> {
        crate::configure::configure(&self.surface, gpu, &self.config)?;
        // SAFETY: the handle is only read here; it belongs to the swap chain
        // just configured, which lives as long as the surface.
        let hal = unsafe { self.surface.as_hal::<wgpu_hal::api::Dx12>() };
        // SAFETY: as above; the swap chain reference is counted.
        self.waitable = hal
            .as_ref()
            .and_then(|s| unsafe { s.waitable_handle() })
            .map(|h| h.0 as usize);
        self.chain = hal.and_then(|s| s.swap_chain());
        Ok(())
    }
}

enum Output {
    Window(Window),
    Offscreen {
        texture: wgpu::Texture,
        view: wgpu::TextureView,
    },
}

struct Bindings {
    layout: wgpu::BindGroupLayout,
    smooth: wgpu::Sampler,
    nearest: wgpu::Sampler,
    bga: wgpu::BindGroupLayout,
    video: wgpu::BindGroupLayout,
    projection: wgpu::Buffer,
    uploaded: Option<[f32; 2]>,
    placeholder: wgpu::TextureView,
}

impl Bindings {
    fn bind(
        &self,
        device: &wgpu::Device,
        atlas: &AtlasTexture,
        pool: Option<&wgpu::TextureView>,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("atlas"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(atlas.view()),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.smooth),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.nearest),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.projection.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(pool.unwrap_or(&self.placeholder)),
                },
            ],
        })
    }
}

pub struct Renderer {
    id: u64,
    gpu: Gpu,
    #[cfg(feature = "dev-tools")]
    choice: AdapterChoice,
    output: Output,
    size: (u32, u32),
    minimized: bool,
    surface_refused: Option<RenderError>,
    format: wgpu::TextureFormat,
    alpha: wgpu::RenderPipeline,
    additive: wgpu::RenderPipeline,
    multiply: wgpu::RenderPipeline,
    bindings: Bindings,
    atlas: AtlasTexture,
    atlas_bind: wgpu::BindGroup,
    bga: crate::bga::BgaArray,
    bga_serial: u64,
    bga_table: Arc<skin_model::bga::BgaTable>,
    bga_upload: Option<crate::bga::BgaUpload>,
    stage_failed: Option<(u64, RenderError)>,
    pub(crate) step: Option<crate::upload::InFlight>,
    #[cfg(feature = "dev-tools")]
    step_delay: Option<Duration>,
    #[cfg(feature = "dev-tools")]
    present_tap: Option<Arc<dyn crate::present_tap::PresentTap>>,
    slice_clock: Arc<dyn TimeSource>,
    #[cfg(feature = "dev-tools")]
    slice_override: Option<Arc<dyn TimeSource>>,
    #[cfg(feature = "dev-tools")]
    chart_bands: u64,
    #[cfg(feature = "dev-tools")]
    text_counts: Vec<(u64, crate::TextCount)>,
    #[cfg(feature = "dev-tools")]
    text_last: Option<(LoadingTextKey, [u32; 2], u64, u64)>,
    video: crate::video::Video,
    loading_movies: skin_model::movie::MovieShows,
    instances: wgpu::Buffer,
    staging: Staging,
    text_cache: TextCache,
    installed_text: Holder,
    installed_loading: Holder,
    text_scratch: TextScratch,
    text_report: TextReport,
    skin: Box<dyn PlaySkin>,
    installed: Option<Installation>,
    screens: [Option<Slot>; 3],
    committed: u64,
    requested: u64,
    resources: u64,
    resource_ids: u64,
    pending: Option<Pending>,
    result_pages: Option<PagesRes>,
    pace_timer: Option<PaceTimer>,
    retire: Retirements,
    staging_entry: Option<usize>,
    watch: Option<(u64, wgpu::SubmissionIndex)>,
    destroy_allowed: bool,
    heavy: std::cell::Cell<HeavyOps>,
    pool_grid: Option<Grid>,
    pool: Option<ChartPool>,
    owed: bool,
    decided: u32,
    #[cfg(test)]
    pool_creations: std::cell::Cell<u32>,
    #[cfg(any(test, feature = "dev-tools"))]
    pool_faults: std::cell::Cell<u32>,
    #[cfg(test)]
    pool_write_fault: Option<fn(&Gpu)>,
    result_released: bool,
    release_figures: [u64; 3],
    result_disabled: bool,
    staged_result_text: Option<(AtlasId, Holder)>,
    result_text_up: Option<ResultTextUp>,
    selection_text_up: Option<SelectionTextUp>,
    #[cfg(any(test, feature = "dev-tools"))]
    atlas_uploads: u64,
    #[cfg(any(test, feature = "dev-tools"))]
    result_chart_writes: u64,
    #[cfg(any(test, feature = "dev-tools"))]
    result_chart_refuse: bool,
    #[cfg(any(test, feature = "dev-tools"))]
    upload_timing: Option<UploadTiming>,
    started: Option<Instant>,
    refused: Option<BuildError>,
    loading_refused: Option<(u64, BuildError)>,
    loading_upload: Option<LoadingUpload>,
    loading_report: Option<crate::TextDone>,
    pages_upload: Option<pages_upload::PagesUpload>,
    pages_report: Option<PagesStep>,
    creation_path: crate::residency::Path,
    fence_values: crate::residency::FenceValues,
    staging_creation: Option<creation::StagingCreation>,
    pages_creation: Option<creation::PagesCreation>,
    import_texture: Option<(crate::residency::NativeCreate, wgpu::Texture)>,
    ticket_deadline: Option<Deadline>,
    holder: crate::residency::ResidencyHolder,
    residency_lines: [Option<crate::residency::ResidencyLine>; 4],
    #[cfg(test)]
    sync_creations: u32,
    creation_clock: Option<Arc<dyn TimeSource>>,
    pacer: Pacer<wgpu::SubmissionIndex>,
    #[cfg(feature = "dev-tools")]
    present_stamps: Option<crate::PresentStamps>,
    #[cfg(feature = "dev-tools")]
    offscreen_wait: Option<Duration>,
    clear: wgpu::Color,
    #[cfg(test)]
    atlas_fault: Option<fn(&Gpu)>,
    #[cfg(test)]
    chart_fault: Option<fn(&Gpu)>,
    #[cfg(test)]
    chart_during_write: Option<Option<skin_model::chart_image::ChartTable>>,
    #[cfg(test)]
    chart_submissions: Vec<(skin_model::chart_image::ChartImage, usize)>,
    #[cfg(test)]
    chart_waits: usize,
    #[cfg(test)]
    chart_wait_fault: Option<fn() -> RenderError>,
    chart: Option<PublishedChart>,
    #[cfg(test)]
    buffer_fault: bool,
    #[cfg(test)]
    pub(crate) text_hooks: text_upload::Hooks,
    #[cfg(feature = "dev-tools")]
    text_wait_fault: bool,
    #[cfg(feature = "dev-tools")]
    step_refusal: bool,
    #[cfg(feature = "dev-tools")]
    selection_requests: Vec<String>,
    #[cfg(feature = "dev-tools")]
    selection_rasterized: usize,
    #[cfg(feature = "dev-tools")]
    selection_prefetched: u64,
    #[cfg(feature = "dev-tools")]
    selection_bitmap_layouts: u64,
    #[cfg(feature = "dev-tools")]
    selection_faults: (bool, bool),
    #[cfg(any(test, feature = "dev-tools"))]
    result_faults: (bool, bool),
    #[cfg(any(test, feature = "dev-tools"))]
    decision_fault: bool,
    #[cfg(feature = "dev-tools")]
    decision_alloc: Option<bool>,
    #[cfg(any(test, feature = "dev-tools"))]
    decision_settle_fault: bool,
    #[cfg(test)]
    pub(crate) decision_after_submit: Option<fn(&Gpu)>,
    #[cfg(test)]
    pub(crate) decision_in_scope: Option<fn(&Gpu)>,
    #[cfg(test)]
    pub(crate) decision_scope_pairs: std::cell::Cell<usize>,
    #[cfg(test)]
    pub(crate) step_submits: std::cell::Cell<usize>,
    #[cfg(test)]
    pub(crate) step_writes: std::cell::RefCell<Vec<u64>>,
    #[cfg(feature = "dev-tools")]
    step_log: ([u64; STEP_LOG], usize),
    #[cfg(test)]
    pub(crate) step_seen: std::cell::Cell<Option<bool>>,
    #[cfg(test)]
    pub(crate) step_cost: std::cell::Cell<Option<Duration>>,
    #[cfg(test)]
    pub(crate) step_clock: Arc<bms_model::VirtualClock>,
    #[cfg(test)]
    pub(crate) step_write_fault: Option<fn(&Gpu)>,
    #[cfg(test)]
    pub(crate) step_submit_fault: Option<fn(&Gpu)>,
    #[cfg(any(test, feature = "dev-tools"))]
    stated: Vec<(Arc<SkinBundle>, u64)>,
    #[cfg(any(test, feature = "dev-tools"))]
    stated_candidates: Vec<(Arc<SkinBundle>, u64)>,
}

impl Renderer {
    pub fn new(target: Target, adapter: AdapterChoice) -> Result<Self, RenderError> {
        #[cfg(feature = "dev-tools")]
        let choice = adapter;
        let instance = gpu::instance();
        let (surface, size) = match target {
            Target::Window {
                window,
                width,
                height,
            } => {
                let s = instance
                    .create_surface(window)
                    .map_err(RenderError::Surface)?;
                (Some(s), (width.max(1), height.max(1)))
            }
            Target::Offscreen { width, height } => (None, (width.max(1), height.max(1))),
        };
        let adapter = gpu::adapter(&instance, adapter, surface.as_ref())?;
        let gpu = gpu::device(&adapter)?;
        #[cfg(not(test))]
        let creation_path = {
            // SAFETY: the adapter outlives this call; the raw adapter is
            // cloned (AddRef).
            let a3 = unsafe { adapter.as_hal::<wgpu_hal::api::Dx12>() }.map(|a| a.as_raw().clone());
            crate::residency::path(gpu.device(), a3)
        };
        #[cfg(test)]
        let creation_path = crate::residency::Path::Sync("unit tests");
        let device = gpu.device();
        let (output, format) = match surface {
            Some(surface) => {
                let mut config = surface
                    .get_default_config(&adapter, size.0, size.1)
                    .ok_or(RenderError::SurfaceUnsupported)?;
                let caps = surface.get_capabilities(&adapter);
                if caps.formats.contains(&wgpu::TextureFormat::Bgra8Unorm) {
                    config.format = wgpu::TextureFormat::Bgra8Unorm;
                }
                config.present_mode = wgpu::PresentMode::Fifo;
                config.desired_maximum_frame_latency = 1;
                let format = config.format;
                let mut w = Window {
                    surface,
                    config,
                    waitable: None,
                    chain: None,
                    #[cfg(feature = "dev-tools")]
                    copy_src: caps.usages.contains(wgpu::TextureUsages::COPY_SRC),
                };
                #[cfg(feature = "dev-tools")]
                crate::configure::before_first_configure();
                w.configure(&gpu)?;
                (Output::Window(w), format)
            }
            None => {
                let format = wgpu::TextureFormat::Rgba8Unorm;
                let (texture, view) = offscreen(device, size, format);
                (Output::Offscreen { texture, view }, format)
            }
        };
        let (alpha, additive, multiply, bindings) = pipelines(&gpu, format);
        let atlas = AtlasTexture::builtin(&gpu);
        let atlas_bind = bindings.bind(device, &atlas, None);
        let bga = crate::bga::BgaArray::stand_in(&gpu, &bindings.bga);
        let video = crate::video::Video::new(&gpu, &bindings.video);
        let skin: Box<dyn PlaySkin> = Box::new(SimpleSkin::new());
        let (capacity, _) = sizes(skin.as_ref());
        let staging = Staging::new(capacity, &skin.canvas([size.0, size.1]));
        let instances = instance_buffer(device, staging.instance_capacity());
        finish_uploads(&gpu)?;
        let mut retire = Retirements::new();
        let _ = retire.reserve(Hold::Standing(ScreenKind::Play));
        #[cfg(feature = "dev-tools")]
        retire.set_probe(gpu.device().clone());
        Ok(Self {
            gpu,
            #[cfg(feature = "dev-tools")]
            choice,
            output,
            size,
            minimized: false,
            surface_refused: None,
            format,
            alpha,
            additive,
            multiply,
            bindings,
            atlas,
            atlas_bind,
            bga,
            bga_serial: 0,
            bga_table: Arc::new(skin_model::bga::BgaTable::ABSENT),
            bga_upload: None,
            step: None,
            stage_failed: None,
            #[cfg(feature = "dev-tools")]
            step_delay: None,
            #[cfg(feature = "dev-tools")]
            present_tap: None,
            slice_clock: Arc::new(crate::upload::MonoClock::new()),
            #[cfg(feature = "dev-tools")]
            slice_override: None,
            #[cfg(feature = "dev-tools")]
            chart_bands: 0,
            #[cfg(feature = "dev-tools")]
            text_counts: Vec::new(),
            #[cfg(feature = "dev-tools")]
            text_last: None,
            video,
            loading_movies: skin_model::movie::MovieShows::default(),
            instances,
            staging,
            text_cache: TextCache::none(),
            installed_text: Holder::default(),
            installed_loading: Holder::default(),
            text_scratch: TextScratch::default(),
            text_report: TextReport::default(),
            skin,
            installed: None,
            screens: [None, None, None],
            committed: 0,
            requested: 0,
            resources: 0,
            resource_ids: 0,
            pending: None,
            result_pages: None,
            pace_timer: None,
            retire,
            staging_entry: None,
            watch: None,
            destroy_allowed: true,
            heavy: std::cell::Cell::new(HeavyOps::default()),
            pool_grid: None,
            pool: None,
            owed: false,
            decided: 0,
            #[cfg(test)]
            pool_creations: std::cell::Cell::new(0),
            #[cfg(any(test, feature = "dev-tools"))]
            pool_faults: std::cell::Cell::new(0),
            #[cfg(test)]
            pool_write_fault: None,
            result_released: false,
            release_figures: [0; 3],
            result_disabled: false,
            staged_result_text: None,
            result_text_up: None,
            selection_text_up: None,
            #[cfg(any(test, feature = "dev-tools"))]
            atlas_uploads: 0,
            #[cfg(any(test, feature = "dev-tools"))]
            result_chart_writes: 0,
            #[cfg(any(test, feature = "dev-tools"))]
            result_chart_refuse: false,
            #[cfg(any(test, feature = "dev-tools"))]
            upload_timing: None,
            started: None,
            refused: None,
            loading_refused: None,
            loading_upload: None,
            loading_report: None,
            pages_upload: None,
            pages_report: None,
            creation_path,
            fence_values: crate::residency::FenceValues::new(),
            staging_creation: None,
            pages_creation: None,
            import_texture: None,
            ticket_deadline: None,
            holder: crate::residency::ResidencyHolder::default(),
            residency_lines: [None, None, None, None],
            #[cfg(test)]
            sync_creations: 0,
            creation_clock: None,
            pacer: Pacer::default(),
            #[cfg(feature = "dev-tools")]
            present_stamps: None,
            #[cfg(feature = "dev-tools")]
            offscreen_wait: Some(OFFSCREEN_FRAME_WAIT),
            clear: wgpu::Color::BLACK,
            #[cfg(test)]
            atlas_fault: None,
            #[cfg(test)]
            chart_fault: None,
            #[cfg(test)]
            chart_during_write: None,
            #[cfg(test)]
            chart_submissions: Vec::new(),
            #[cfg(test)]
            chart_waits: 0,
            #[cfg(test)]
            chart_wait_fault: None,
            chart: None,
            #[cfg(test)]
            buffer_fault: false,
            #[cfg(test)]
            text_hooks: text_upload::Hooks::default(),
            #[cfg(feature = "dev-tools")]
            text_wait_fault: false,
            #[cfg(feature = "dev-tools")]
            step_refusal: false,
            #[cfg(feature = "dev-tools")]
            selection_requests: Vec::new(),
            #[cfg(feature = "dev-tools")]
            selection_rasterized: 0,
            #[cfg(feature = "dev-tools")]
            selection_prefetched: 0,
            #[cfg(feature = "dev-tools")]
            selection_bitmap_layouts: 0,
            #[cfg(feature = "dev-tools")]
            selection_faults: (false, false),
            #[cfg(any(test, feature = "dev-tools"))]
            result_faults: (false, false),
            #[cfg(any(test, feature = "dev-tools"))]
            decision_fault: false,
            #[cfg(feature = "dev-tools")]
            decision_alloc: None,
            #[cfg(any(test, feature = "dev-tools"))]
            decision_settle_fault: false,
            #[cfg(test)]
            decision_after_submit: None,
            #[cfg(test)]
            decision_in_scope: None,
            #[cfg(test)]
            decision_scope_pairs: std::cell::Cell::new(0),
            #[cfg(test)]
            step_submits: std::cell::Cell::new(0),
            #[cfg(test)]
            step_writes: std::cell::RefCell::new(Vec::new()),
            #[cfg(feature = "dev-tools")]
            step_log: ([0; STEP_LOG], 0),
            #[cfg(test)]
            step_seen: std::cell::Cell::new(None),
            #[cfg(test)]
            step_cost: std::cell::Cell::new(None),
            #[cfg(test)]
            step_clock: Arc::new(bms_model::VirtualClock::new(bms_model::TimeUs(0))),
            #[cfg(test)]
            step_write_fault: None,
            #[cfg(test)]
            step_submit_fault: None,
            #[cfg(any(test, feature = "dev-tools"))]
            stated: Vec::new(),
            #[cfg(any(test, feature = "dev-tools"))]
            stated_candidates: Vec::new(),
            id: RENDERERS.fetch_add(1, Ordering::Relaxed),
        })
    }

    pub(crate) const fn id(&self) -> u64 {
        self.id
    }

    #[must_use]
    pub const fn size(&self) -> (u32, u32) {
        self.size
    }

    #[must_use]
    pub const fn target(&self) -> [u32; 2] {
        [self.size.0, self.size.1]
    }

    #[must_use]
    pub const fn is_minimized(&self) -> bool {
        self.minimized
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            self.minimized = true;
            return;
        }
        self.minimized = false;
        let max = self.gpu.device().limits().max_texture_dimension_2d;
        let size = (width.min(max), height.min(max));
        if size == self.size {
            return;
        }
        let device = self.gpu.device();
        match &mut self.output {
            Output::Window(w) => {
                let old = (w.config.width, w.config.height);
                w.config.width = size.0;
                w.config.height = size.1;
                if let Err(e) = w.configure(&self.gpu) {
                    w.config.width = old.0;
                    w.config.height = old.1;
                    self.surface_refused = Some(e);
                    return;
                }
            }
            Output::Offscreen { texture, view } => {
                (*texture, *view) = offscreen(device, size, self.format);
            }
        }
        self.size = size;
        self.project();
        let target = self.target();
        for slot in self.screens.iter_mut().flatten() {
            let canvas = slot.installation.bundle().skin().canvas(target);
            slot.resources.staging.project(&canvas);
        }
        if let Some(Pending {
            token,
            skin: Some(skin),
            res: PendingRes::Own(r),
            ..
        }) = &mut self.pending
            && token.kind == ScreenKind::Play
        {
            r.staging.project(&skin.canvas(target));
        }
    }

    fn project(&mut self) {
        let canvas = self.skin.canvas(self.target());
        self.staging.project(&canvas);
    }

    const fn screen(kind: ScreenKind) -> Option<usize> {
        match kind {
            ScreenKind::Play => None,
            ScreenKind::Selection => Some(0),
            ScreenKind::Decision => Some(1),
            ScreenKind::Result => Some(2),
        }
    }

    fn committed_installation(&self, kind: ScreenKind) -> Option<&Installation> {
        match Self::screen(kind) {
            None => self.installed.as_ref(),
            Some(i) => self
                .screens
                .get(i)
                .and_then(Option::as_ref)
                .map(|s| &s.installation),
        }
    }

    pub fn set_skin(&mut self, skin: Box<dyn PlaySkin>) -> Result<(), RenderError> {
        let (capacity, runs) = sizes(skin.as_ref());
        let held = (usize::try_from(capacity).ok(), usize::try_from(runs).ok());
        if held
            != (
                Some(self.staging.capacity()),
                Some(self.staging.run_capacity()),
            )
        {
            let device = self.gpu.device();
            let max = device.limits().max_buffer_size;
            let instances = capacity.saturating_add(OVERLAY_SPRITES);
            let instances = usize::try_from(instances).unwrap_or(usize::MAX);
            if instance_bytes(instances) > max {
                return Err(RenderError::Capacity {
                    sprites: capacity,
                    max,
                });
            }
            let staged = self.staging.instance_capacity();
            self.staging.set_capacity(capacity, runs);
            if self.staging.instance_capacity() != staged {
                self.instances = instance_buffer(device, self.staging.instance_capacity());
            }
        }
        self.skin = skin;
        self.skin.set_bga_images(Arc::clone(&self.bga_table));
        self.installed = None;
        self.chart = None;
        self.installed_text = Holder::default();
        self.installed_loading = Holder::default();
        self.refused = None;
        self.loading_refused = None;
        self.project();
        Ok(())
    }

    #[must_use]
    pub fn atlas_limits(&self) -> AtlasLimits {
        skin_atlas::atlas_limits(self.gpu.device())
    }

    pub fn install_atlas(
        &mut self,
        pages: &AtlasPages<'_>,
        clips: ClipTable,
    ) -> Result<(), RenderError> {
        #[cfg(test)]
        let fault = self.atlas_fault.take();
        let device = self.gpu.device();
        let layers =
            skin_atlas::check_pages(pages, &device.limits()).map_err(RenderError::Atlas)?;
        let ((atlas, bind), refused) = skin_atlas::scoped(device, || {
            let atlas = AtlasTexture::upload(&self.gpu, pages, layers);
            let bind = self.bindings.bind(device, &atlas, None);
            #[cfg(test)]
            if let Some(fault) = fault {
                fault(&self.gpu);
            }
            self.gpu.submit([]);
            (atlas, bind)
        });
        if let Some(e) = refused {
            return Err(RenderError::Atlas(UploadError::Device(e)));
        }
        wait_for_gpu(&self.gpu)?;
        self.atlas_bind = bind;
        self.staging.set_clips(clips);
        self.atlas = atlas;
        self.resources = self.next_resources_id();
        self.cancel_built();
        Ok(())
    }

    #[must_use]
    pub const fn atlas_size(&self) -> (u32, u32) {
        (self.atlas.side(), self.atlas.layers())
    }

    pub(crate) const fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    #[must_use]
    pub const fn gpu(&self) -> &Gpu {
        &self.gpu
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn choice(&self) -> AdapterChoice {
        self.choice
    }

    pub fn load(&mut self, chart: &Chart, section: Option<&Section>) -> Result<(), RenderError> {
        self.skin
            .load_chart(chart, section)
            .map_err(RenderError::Skin)?;
        self.refused = None;
        self.project();
        finish_uploads(&self.gpu)
    }

    pub fn prepare_attempt(&mut self, a: &AttemptInput<'_>) -> Result<(), RenderError> {
        let a = AttemptInput {
            target: self.target(),
            ..*a
        };
        self.skin
            .prepare(&self.gpu, &a)
            .map_err(RenderError::Skin)?;
        self.skin.set_bga_images(Arc::clone(&self.bga_table));
        self.refused = None;
        self.project();
        finish_uploads(&self.gpu)
    }

    #[must_use]
    pub const fn device_generation(&self) -> u64 {
        self.id
    }

    #[must_use]
    pub fn installed(&self, kind: ScreenKind) -> Option<&Arc<SkinBundle>> {
        self.committed_installation(kind).map(Installation::bundle)
    }

    #[must_use]
    pub fn installation(&self, kind: ScreenKind) -> Option<Installation> {
        self.committed_installation(kind).cloned()
    }

    #[must_use]
    pub const fn resource_generation(&self) -> u64 {
        self.resources
    }

    #[must_use]
    pub fn capacity(&self) -> (usize, usize) {
        (self.staging.capacity(), self.staging.run_capacity())
    }

    #[must_use]
    pub const fn clips(&self) -> &ClipTable {
        self.staging.clips()
    }

    #[must_use]
    pub fn staged(&self) -> Option<PreparedToken> {
        self.pending.as_ref().map(|p| p.token)
    }

    #[must_use]
    pub fn staged_drawable(&self) -> Option<PreparedToken> {
        self.pending
            .as_ref()
            .filter(|p| p.writes.is_none() && p.skin.is_some())
            .map(|p| p.token)
    }

    #[must_use]
    pub fn staged_ready(&self) -> Option<PreparedToken> {
        self.pending
            .as_ref()
            .filter(|p| !p.stepping())
            .map(|p| p.token)
    }

    pub fn stage(
        &mut self,
        bundle: &Arc<SkinBundle>,
        a: &AttemptInput<'_>,
        request: u64,
    ) -> Result<PreparedToken, RenderError> {
        let staged = self.stage_with(ScreenKind::Play, bundle, Some(a), request, false)?;
        self.finish_staging(staged, request)
    }

    pub fn stage_stepped(
        &mut self,
        bundle: &Arc<SkinBundle>,
        a: &AttemptInput<'_>,
        request: u64,
    ) -> Result<Option<PreparedToken>, RenderError> {
        self.stage_with(ScreenKind::Play, bundle, Some(a), request, true)
    }

    pub fn install(
        &mut self,
        kind: ScreenKind,
        bundle: &Arc<SkinBundle>,
        request: u64,
    ) -> Result<PreparedToken, RenderError> {
        let staged = self.stage_with(kind, bundle, None, request, false)?;
        self.finish_staging(staged, request)
    }

    pub fn install_stepped(
        &mut self,
        kind: ScreenKind,
        bundle: &Arc<SkinBundle>,
        request: u64,
    ) -> Result<Option<PreparedToken>, RenderError> {
        if kind != ScreenKind::Result {
            return self.stage_with(kind, bundle, None, request, true);
        }
        let allowed = std::mem::replace(&mut self.destroy_allowed, false);
        let staged = self.stage_with(kind, bundle, None, request, true);
        self.destroy_allowed = allowed;
        staged
    }

    #[must_use]
    pub fn install_creates(&self, kind: ScreenKind, bundle: &Arc<SkinBundle>) -> bool {
        !self
            .committed_installation(kind)
            .is_some_and(|i| Arc::ptr_eq(i.bundle(), bundle))
            && self.committed_atlas(kind) != Some(bundle.atlas_id())
    }

    #[must_use]
    pub fn room_waits(&self, kind: ScreenKind, bundle: &Arc<SkinBundle>) -> bool {
        if self
            .committed_installation(kind)
            .is_some_and(|i| Arc::ptr_eq(i.bundle(), bundle))
        {
            return false;
        }
        let own = self.committed_atlas(kind) != Some(bundle.atlas_id());
        self.waits_for_residency(kind, self.candidate_charge(kind, bundle), own)
    }

    #[must_use]
    pub fn pages_room_waits(&self, pages: &Arc<PackedPages>) -> bool {
        if self.result_disabled || self.committed_atlas(ScreenKind::Result) == Some(pages.id()) {
            return false;
        }
        self.waits_for_residency(ScreenKind::Result, pages_texels(pages), true)
    }

    fn waits_for_residency(&self, kind: ScreenKind, charge: u64, entry: bool) -> bool {
        let no_entry = entry
            && self.retire.free() == 0
            && !(self.destroy_allowed && self.retire.oldest(false).is_some());
        (no_entry && self.retire.residing_pending())
            || matches!(
                self.reclaim(kind, charge, self.destroy_allowed),
                Reclaim::Wait
            )
    }

    #[must_use]
    pub fn install_room(&self, kind: ScreenKind, bundle: &Arc<SkinBundle>) -> bool {
        if !self.destroy_allowed
            || self
                .committed_installation(kind)
                .is_some_and(|i| Arc::ptr_eq(i.bundle(), bundle))
        {
            return true;
        }
        let charge = self.candidate_charge(kind, bundle);
        match self.reclaim(kind, charge, true) {
            Reclaim::Refused(_) => return true,
            Reclaim::Wait => return false,
            _ => {}
        }
        let entries = match self.reclaim(kind, charge, false) {
            Reclaim::Fits => 1,
            Reclaim::Reduce(layers) if self.pool.as_ref().is_some_and(|p| p.layers() > layers) => {
                if self.retire.retired_pool_entry().is_some() {
                    return false;
                }
                2
            }
            Reclaim::Reduce(_) => 1,
            Reclaim::Destroy | Reclaim::ReleaseResult | Reclaim::Refused(_) | Reclaim::Wait => {
                return false;
            }
        };
        self.retire.free() >= entries
            || (self.retire.oldest(false).is_none() && !self.retire.residing_pending())
    }

    pub fn stage_early(
        &mut self,
        bundle: &Arc<SkinBundle>,
        request: u64,
    ) -> Result<Option<PreparedToken>, RenderError> {
        let allowed = std::mem::replace(&mut self.destroy_allowed, false);
        let staged = self.stage_with(ScreenKind::Play, bundle, None, request, true);
        self.destroy_allowed = allowed;
        staged
    }

    #[must_use]
    pub fn early_room(&self, bundle: &Arc<SkinBundle>) -> EarlyRoom {
        if self
            .committed_installation(ScreenKind::Play)
            .is_some_and(|i| Arc::ptr_eq(i.bundle(), bundle))
        {
            return EarlyRoom::Fits;
        }
        let charge = self.candidate_charge(ScreenKind::Play, bundle);
        let entries = match self.reclaim(ScreenKind::Play, charge, false) {
            Reclaim::Fits => Some(1),
            Reclaim::Reduce(layers) if self.pool.as_ref().is_some_and(|p| p.layers() > layers) => {
                if self.retire.retired_pool_entry().is_some() {
                    return EarlyRoom::Wait;
                }
                Some(2)
            }
            Reclaim::Reduce(_) => Some(1),
            Reclaim::Destroy | Reclaim::ReleaseResult | Reclaim::Refused(_) | Reclaim::Wait => None,
        };
        if let Some(entries) = entries {
            return if self.retire.free() >= entries {
                EarlyRoom::Fits
            } else if self.retire.oldest(false).is_some() || self.retire.residing_pending() {
                EarlyRoom::Wait
            } else {
                EarlyRoom::Refused
            };
        }
        match self.reclaim(ScreenKind::Play, charge, true) {
            Reclaim::Refused(_) => EarlyRoom::Refused,
            Reclaim::ReleaseResult if self.retire.charged() == 0 => {
                let reduces = self.pool.as_ref().is_some_and(|p| p.layers() > 1);
                if reduces && (self.retire.retired_pool_entry().is_some() || self.retire.free() < 2)
                {
                    EarlyRoom::Wait
                } else {
                    EarlyRoom::Release
                }
            }
            _ => EarlyRoom::Wait,
        }
    }

    #[must_use]
    pub fn play_releases_result(&self, bundle: &Arc<SkinBundle>) -> bool {
        if self
            .committed_installation(ScreenKind::Play)
            .is_some_and(|i| Arc::ptr_eq(i.bundle(), bundle))
        {
            return false;
        }
        let charge = self.candidate_charge(ScreenKind::Play, bundle);
        matches!(
            self.reclaim(ScreenKind::Play, charge, self.destroy_allowed),
            Reclaim::ReleaseResult
        )
    }

    pub fn release_result_deferred(&mut self, bundle: &SkinBundle) -> Result<(), RenderError> {
        let allowed = std::mem::replace(&mut self.destroy_allowed, false);
        let reduced = self.reduce_pool(1, ScreenKind::Play);
        self.destroy_allowed = allowed;
        reduced?;
        let charge = self.candidate_charge(ScreenKind::Play, bundle);
        self.release_figures = [
            self.needed(ScreenKind::Play, charge),
            self.charge(ScreenKind::Result),
            SHARED_TEXELS,
        ];
        self.remove(ScreenKind::Result);
        self.result_released = true;
        Ok(())
    }

    pub fn adopt_staging(
        &mut self,
        early: u64,
        request: u64,
        a: &AttemptInput<'_>,
    ) -> Result<bool, RenderError> {
        let held = self.pending.as_ref().is_some_and(|p| {
            p.token.request == early
                && p.token.kind == ScreenKind::Play
                && p.skin.is_some()
                && p.text_up.is_none()
        });
        let failed = self.stage_failed.as_ref().is_some_and(|(r, _)| *r == early);
        if !held || failed || request <= self.requested {
            return Ok(false);
        }
        let Some(mut p) = self.pending.take() else {
            return Ok(false);
        };
        let Pending {
            skin: Some(skin),
            res,
            ..
        } = &mut p
        else {
            self.pending = Some(p);
            return Ok(false);
        };
        let bundle = Arc::clone(skin.bundle());
        self.text_report = TextReport::default();
        match self.prepare_staged(skin, res, &bundle, a, true) {
            Ok((text, text_up)) => {
                p.text = text;
                p.text_up = text_up;
                let before = p.token;
                p.token.request = request;
                if let Some(up) = &mut self.loading_upload
                    && up.on == LoadingOn::Staged(before)
                {
                    up.on = LoadingOn::Staged(p.token);
                }
                self.requested = request;
                self.pending = Some(p);
                Ok(true)
            }
            Err(e) => {
                self.retire_candidate(p);
                Err(e)
            }
        }
    }

    fn finish_staging(
        &mut self,
        mut staged: Option<PreparedToken>,
        request: u64,
    ) -> Result<PreparedToken, RenderError> {
        loop {
            if let Some(token) = staged {
                return Ok(token);
            }
            self.step_staging();
            if self.step.is_some() && !self.step_completed() {
                wait_for_gpu(&self.gpu)?;
            }
            staged = self.staging_answer(request)?;
        }
    }

    pub fn admit(&self, kind: ScreenKind, bundle: &SkinBundle) -> Result<(), RenderError> {
        if self
            .committed_installation(kind)
            .is_some_and(|i| std::ptr::eq(Arc::as_ptr(i.bundle()), bundle))
        {
            return Ok(());
        }
        let charge = self.candidate_charge(kind, bundle);
        match self.reclaim(kind, charge, false) {
            Reclaim::Fits | Reclaim::Destroy | Reclaim::Reduce(_) => Ok(()),
            Reclaim::Wait => Err(RenderError::RoomPending { kind }),
            Reclaim::ReleaseResult | Reclaim::Refused(_) => Err(RenderError::Admission {
                kind,
                needed: self.needed(kind, charge),
                limit: SHARED_TEXELS,
            }),
        }
    }

    fn reclaim(&self, kind: ScreenKind, charge: u64, destroy: bool) -> Reclaim {
        let entries = self.retire.charged();
        let held = self.held_charge();
        let stuck = self.retire.unsettled_charge();
        let base = self.committed_needed(kind, charge).saturating_add(held);
        let all = base.saturating_add(entries);
        let least = if destroy {
            base.saturating_add(stuck)
        } else {
            all
        };
        match self.reclaim_from(kind, all, least, destroy) {
            Reclaim::Refused(needed) if held.saturating_add(stuck) > 0 => {
                let freed = least.saturating_sub(held).saturating_sub(stuck);
                match self.reclaim_from(kind, freed, freed, destroy) {
                    Reclaim::Refused(_) => Reclaim::Refused(needed),
                    _ => Reclaim::Wait,
                }
            }
            r => r,
        }
    }

    fn reclaim_from(&self, kind: ScreenKind, all: u64, least: u64, destroy: bool) -> Reclaim {
        let (layer, optional) = if kind == ScreenKind::Selection {
            (0, 0)
        } else {
            (self.pool_layer(), self.pool_layers().saturating_sub(1))
        };
        let fits = |base: u64, kept: u32| {
            base.saturating_add(layer.saturating_mul(u64::from(kept))) <= SHARED_TEXELS
        };
        if fits(all, optional) {
            return Reclaim::Fits;
        }
        if fits(least, optional) {
            return Reclaim::Destroy;
        }
        if let Some(kept) = (0..optional).rev().find(|&k| fits(least, k)) {
            return Reclaim::Reduce(kept + 1);
        }
        let result = self.charge(ScreenKind::Result);
        if destroy
            && kind == ScreenKind::Play
            && result > 0
            && least.saturating_sub(result) <= SHARED_TEXELS
        {
            return Reclaim::ReleaseResult;
        }
        Reclaim::Refused(least)
    }

    fn needed(&self, kind: ScreenKind, charge: u64) -> u64 {
        self.committed_needed(kind, charge)
            .saturating_add(self.retire.charged())
            .saturating_add(self.held_charge())
    }

    fn committed_needed(&self, kind: ScreenKind, charge: u64) -> u64 {
        let staged = self.pending_charge().filter(|&(k, _)| k != kind);
        KINDS
            .iter()
            .filter(|&&k| k != kind)
            .fold(charge, |sum, &k| {
                let pending = staged.filter(|&(s, _)| s == k).map_or(0, |(_, c)| c);
                sum.saturating_add(self.charge(k).max(pending))
            })
    }

    fn pending_charge(&self) -> Option<(ScreenKind, u64)> {
        let Some(p) = &self.pending else {
            return self.creation_charge();
        };
        let charge = match (&p.skin, &p.pages) {
            (Some(s), _) => self.candidate_charge(p.token.kind, s.bundle()),
            (None, Some(pages)) => pages_texels(pages),
            (None, None) => 0,
        };
        Some((p.token.kind, charge))
    }

    fn fits_now(&self, kind: ScreenKind, charge: u64) -> bool {
        let optional = if kind == ScreenKind::Selection {
            0
        } else {
            self.pool_optional()
        };
        self.needed(kind, charge).saturating_add(optional) <= SHARED_TEXELS
    }

    fn admit_reclaiming(&mut self, kind: ScreenKind, charge: u64) -> Result<(), RenderError> {
        #[cfg(feature = "dev-tools")]
        if kind == ScreenKind::Play {
            crate::probe::mark(
                "adm:result_charge",
                i64::try_from(self.charge(ScreenKind::Result)).unwrap_or(-1),
            );
        }
        match self.reclaim(kind, charge, self.destroy_allowed) {
            Reclaim::Fits => Ok(()),
            Reclaim::Destroy => {
                while !self.fits_now(kind, charge) {
                    let Some(i) = self.retire.oldest(true) else {
                        break;
                    };
                    self.destroy_now(i)?;
                }
                if self.fits_now(kind, charge) {
                    Ok(())
                } else if self.retire.residing_pending() || self.held_charge() > 0 {
                    Err(RenderError::RoomPending { kind })
                } else {
                    Err(RenderError::Admission {
                        kind,
                        needed: self.needed(kind, charge),
                        limit: SHARED_TEXELS,
                    })
                }
            }
            Reclaim::Wait => Err(RenderError::RoomPending { kind }),
            Reclaim::Reduce(layers) => {
                self.destroy_charged()?;
                self.reduce_pool(layers, kind)
            }
            Reclaim::ReleaseResult => {
                self.destroy_charged()?;
                self.reduce_pool(1, kind)?;
                self.release_figures = [
                    self.needed(kind, charge),
                    self.charge(ScreenKind::Result),
                    SHARED_TEXELS,
                ];
                self.remove(ScreenKind::Result);
                #[cfg(feature = "dev-tools")]
                {
                    crate::probe::mark("adm:result_released", 1);
                    crate::probe::arm_post(8);
                }
                self.result_released = true;
                self.destroy_charged()
            }
            Reclaim::Refused(needed) => Err(RenderError::Admission {
                kind,
                needed,
                limit: SHARED_TEXELS,
            }),
        }
    }

    fn destroy_charged(&mut self) -> Result<(), RenderError> {
        if !self.destroy_allowed {
            return Ok(());
        }
        while let Some(i) = self.retire.oldest(true) {
            self.destroy_now(i)?;
        }
        Ok(())
    }

    fn destroy_now(&mut self, i: usize) -> Result<(), RenderError> {
        if let Some(last) = self.retire.last_use(i)
            && last > self.gpu.seen()
        {
            if last > self.gpu.latest() {
                let _ = self.gpu.submit([]);
            }
            wait_for_gpu(&self.gpu)?;
        }
        let seen = self.gpu.seen();
        while let Some(d) = self.retire.destroy_part(i, seen, true) {
            if d.part != Part::Light {
                self.note_heavy();
            }
            if d.freed {
                break;
            }
        }
        Ok(())
    }

    fn reserve_room(&mut self, hold: Hold, kind: ScreenKind) -> Result<usize, RenderError> {
        loop {
            if let Some(i) = self.retire.reserve(hold) {
                return Ok(i);
            }
            match self.retire.oldest(false) {
                Some(i) if self.destroy_allowed => self.destroy_now(i)?,
                None if self.retire.residing_pending() => {
                    return Err(RenderError::RoomPending { kind });
                }
                _ => return Err(RenderError::ListFull { kind }),
            }
        }
    }

    fn admit_bundle(
        &mut self,
        kind: ScreenKind,
        bundle: &Arc<SkinBundle>,
    ) -> Result<(), RenderError> {
        if self
            .committed_installation(kind)
            .is_some_and(|i| Arc::ptr_eq(i.bundle(), bundle))
        {
            return Ok(());
        }
        self.admit_reclaiming(kind, self.candidate_charge(kind, bundle))
    }

    fn candidate_charge(&self, kind: ScreenKind, bundle: &SkinBundle) -> u64 {
        #[cfg(any(test, feature = "dev-tools"))]
        if let Some((_, texels)) = self
            .stated_candidates
            .iter()
            .find(|(b, _)| std::ptr::eq(Arc::as_ptr(b), bundle))
        {
            return *texels;
        }
        let firm = if kind == ScreenKind::Selection {
            self.pool_grid_for(bundle).map_or(0, |g| g.layer_texels())
        } else {
            0
        };
        charge_of(bundle).saturating_add(firm)
    }

    fn pool_layers(&self) -> u32 {
        match &self.pool {
            Some(p) => p.layers(),
            None if self.owed => self.decided,
            None => 0,
        }
    }

    fn pool_layer(&self) -> u64 {
        self.pool_grid.as_ref().map_or(0, Grid::layer_texels)
    }

    fn pool_firm(&self) -> u64 {
        if self.pool_layers() > 0 {
            self.pool_layer()
        } else {
            0
        }
    }

    fn pool_optional(&self) -> u64 {
        self.pool_layer()
            .saturating_mul(u64::from(self.pool_layers().saturating_sub(1)))
    }

    fn charge(&self, kind: ScreenKind) -> u64 {
        match self.committed_installation(kind) {
            Some(i) if kind == ScreenKind::Selection => self
                .committed_charge(i.bundle())
                .saturating_add(self.pool_firm()),
            Some(i) => self.committed_charge(i.bundle()),
            None if kind == ScreenKind::Result => self
                .result_pages
                .as_ref()
                .map_or(0, |p| pages_texels(&p.pages))
                .saturating_add(self.pages_charge()),
            None => 0,
        }
    }

    fn pages_charge(&self) -> u64 {
        self.pages_upload
            .as_ref()
            .map_or(0, |u| pages_texels(&u.res.pages))
            .saturating_add(self.pages_creation_charge())
    }

    fn committed_atlas(&self, kind: ScreenKind) -> Option<AtlasId> {
        let i = Self::screen(kind)?;
        match self.screens.get(i).and_then(Option::as_ref) {
            Some(slot) => Some(slot.installation.bundle().atlas_id()),
            None if kind == ScreenKind::Result => self.result_pages.as_ref().map(|p| p.pages.id()),
            None => None,
        }
    }

    fn committed_charge(&self, bundle: &Arc<SkinBundle>) -> u64 {
        #[cfg(any(test, feature = "dev-tools"))]
        if let Some((_, texels)) = self.stated.iter().find(|(b, _)| Arc::ptr_eq(b, bundle)) {
            return *texels;
        }
        charge_of(bundle)
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub fn state_charge(&mut self, bundle: &Arc<SkinBundle>, texels: u64) {
        self.stated.retain(|(b, _)| !Arc::ptr_eq(b, bundle));
        self.stated.push((Arc::clone(bundle), texels));
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub fn state_candidate_charge(&mut self, bundle: &Arc<SkinBundle>, texels: u64) {
        self.stated_candidates
            .retain(|(b, _)| !Arc::ptr_eq(b, bundle));
        self.stated_candidates.push((Arc::clone(bundle), texels));
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub fn refuse_next_pools(&self, n: u32) {
        self.pool_faults.set(n);
    }

    #[must_use]
    pub fn menu_charges(&self) -> u64 {
        let firm = self.pool_grid.map_or(0, |g| g.layer_texels());
        let selection = self
            .committed_installation(ScreenKind::Selection)
            .map_or(0, |i| {
                self.committed_charge(i.bundle()).saturating_add(firm)
            });
        selection.saturating_add(self.charge(ScreenKind::Decision))
    }

    #[must_use]
    pub fn admission(&self) -> Admission {
        Admission {
            committed: KINDS.map(|k| self.charge(k)),
            candidate: self.pending_charge(),
            firm: self.pool_firm(),
            pool: self.pool_optional(),
            filled: self.retire.charged(),
            retired_pool: self.retire.retired_pool(),
            held: self.held_charge(),
        }
    }

    fn pool_grid_for(&self, bundle: &SkinBundle) -> Option<Grid> {
        if bundle.chart_layer().is_some() || !bundle.skin().has_chart_images() {
            return None;
        }
        let side = bundle.side().max(skin_model::MIN_TEXT_SIDE);
        let cells = bundle.skin().chart_cells(self.target(), side);
        Grid::of(cells, side, &self.gpu.device().limits())
    }

    fn fitting_layers(grid: &Grid, used: u64) -> u32 {
        let room = SHARED_TEXELS.saturating_sub(used) / grid.layer_texels().max(1);
        u32::try_from(room)
            .unwrap_or(u32::MAX)
            .saturating_add(1)
            .min(grid.max_layers())
    }

    fn make_pool(
        &self,
        grid: Grid,
        layers: u32,
        atlas: &AtlasTexture,
    ) -> Option<(ChartPool, wgpu::BindGroup)> {
        let tries = [Some(layers), (layers > 1).then_some(1)];
        tries.into_iter().flatten().find_map(|layers| {
            #[cfg(any(test, feature = "dev-tools"))]
            let fault = self.pool_faults.get() > 0;
            #[cfg(any(test, feature = "dev-tools"))]
            self.pool_faults
                .set(self.pool_faults.get().saturating_sub(1));
            #[cfg(test)]
            self.pool_creations.set(self.pool_creations.get() + 1);
            let device = self.gpu.device();
            let ((pool, bind), refused) = skin_atlas::scoped(device, || {
                let pool = ChartPool::create(&self.gpu, grid, layers);
                let bind = self.bindings.bind(device, atlas, Some(pool.view()));
                #[cfg(any(test, feature = "dev-tools"))]
                if fault {
                    pool_fault(&self.gpu);
                }
                (pool, bind)
            });
            self.note_heavy();
            refused.is_none().then_some((pool, bind))
        })
    }

    fn selection_slot(&self) -> Option<&Slot> {
        let i = Self::screen(ScreenKind::Selection)?;
        self.screens.get(i)?.as_ref()
    }

    fn selection_slot_mut(&mut self) -> Option<&mut Slot> {
        let i = Self::screen(ScreenKind::Selection)?;
        self.screens.get_mut(i)?.as_mut()
    }

    fn rebind_selection(&mut self, bind: wgpu::BindGroup) -> Option<wgpu::BindGroup> {
        let slot = self.selection_slot_mut()?;
        Some(std::mem::replace(&mut slot.resources.atlas_bind, bind))
    }

    fn reduce_pool(&mut self, layers: u32, kind: ScreenKind) -> Result<(), RenderError> {
        match &self.pool {
            Some(p) if p.layers() > layers => {}
            Some(_) => return Ok(()),
            None => {
                if self.owed && self.decided > layers {
                    self.decided = layers;
                }
                return Ok(());
            }
        }
        if let Some(i) = self.retire.retired_pool_entry() {
            if !self.destroy_allowed {
                return Err(RenderError::ListFull { kind });
            }
            self.destroy_now(i)?;
        }
        let entry = self.reserve_room(Hold::PoolOp, kind)?;
        let Some(pool) = self.pool.take() else {
            self.retire.release(entry);
            return Ok(());
        };
        let placeholder = self.selection_slot().map(|slot| {
            self.bindings
                .bind(self.gpu.device(), &slot.resources.atlas, None)
        });
        let replaced = placeholder.and_then(|b| self.rebind_selection(b));
        let pool = pool.retire();
        let f = Filled {
            charge: pool.texels(),
            last_use: pool.last_use,
            pool: Some(PoolPart {
                pool,
                bind: replaced,
            }),
            ..Filled::new(Array::None, ScreenKind::Selection, Class::RetiredPool)
        };
        self.retire_into(Some(entry), f);
        self.owed = true;
        self.decided = layers;
        Ok(())
    }

    pub fn regrow_pool(&mut self) -> Option<PoolLayout> {
        if self.gpu.lost() {
            return None;
        }
        let Some(grid) = self.pool_grid else {
            return self.pool();
        };
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.token.kind == ScreenKind::Selection)
            || self.retire.pool_held()
        {
            return self.pool();
        }
        let current = self.pool_layers();
        let firm = if current == 0 { grid.layer_texels() } else { 0 };
        let staged = self.admission().candidate;
        let used = KINDS.iter().fold(firm, |sum, &k| {
            let charge = match staged {
                Some((kind, c)) if kind == k => self.charge(k).max(c),
                _ => self.charge(k),
            };
            sum.saturating_add(charge)
        });
        let used = used
            .saturating_add(self.retire.charged())
            .saturating_add(self.held_charge());
        if used > SHARED_TEXELS {
            return self.pool();
        }
        let layers = Self::fitting_layers(&grid, used);
        let live = self.pool.as_ref().map_or(0, ChartPool::layers);
        if live > 0 && layers <= live {
            return self.pool();
        }
        let entry = if live > 0 {
            match self.retire.reserve(Hold::PoolOp) {
                Some(i) => Some(i),
                None => return self.pool(),
            }
        } else {
            None
        };
        let made = self.selection_slot().and_then(|slot| {
            self.make_pool(grid, layers, &slot.resources.atlas)
                .filter(|(p, _)| live == 0 || p.layers() == layers)
        });
        let Some((pool, bind)) = made else {
            if let Some(i) = entry {
                self.retire.release(i);
            }
            if live == 0 {
                self.owed = false;
                self.decided = 0;
            }
            return self.pool();
        };
        let replaced = self.rebind_selection(bind);
        self.owed = false;
        self.decided = 0;
        match (self.pool.replace(pool), entry) {
            (Some(old), Some(entry)) => {
                let old = old.retire();
                let f = Filled {
                    charge: old.texels(),
                    last_use: old.last_use,
                    pool: Some(PoolPart {
                        pool: old,
                        bind: replaced,
                    }),
                    ..Filled::new(Array::None, ScreenKind::Selection, Class::RetiredPool)
                };
                self.retire_into(Some(entry), f);
            }
            (old, entry) => {
                drop(old);
                if let Some(i) = entry {
                    self.retire.release(i);
                }
            }
        }
        self.pool()
    }

    pub fn make_owed_pool(&mut self) -> bool {
        if !self.owed || self.pool.is_some() || self.gpu.lost() || self.retire.pool_held() {
            return false;
        }
        let Some(grid) = self.pool_grid else {
            self.owed = false;
            self.decided = 0;
            return false;
        };
        let layers = self.decided.max(1);
        let made = self
            .selection_slot()
            .and_then(|slot| self.make_pool(grid, layers, &slot.resources.atlas));
        self.owed = false;
        self.decided = 0;
        if let Some((pool, bind)) = made {
            let _ = self.rebind_selection(bind);
            self.pool = Some(pool);
        }
        true
    }

    #[must_use]
    pub const fn pool_owed(&self) -> bool {
        self.owed
    }

    #[must_use]
    pub fn pool(&self) -> Option<PoolLayout> {
        if self.gpu.lost() {
            return None;
        }
        self.pool.as_ref().map(ChartPool::layout)
    }

    #[must_use]
    pub fn pool_chart_key(&self) -> Option<skin_model::chart_image::ChartKey> {
        let pool = self.pool.as_ref()?;
        let i = Self::screen(ScreenKind::Selection)?;
        let s = self.screens.get(i)?.as_ref()?;
        (!self.gpu.lost()).then(|| skin_model::chart_image::ChartKey {
            renderer: self.id,
            installation: s.installation.loading().id(),
            atlas: s.installation.bundle().atlas_id().0,
            generation: pool.generation(),
        })
    }

    #[must_use]
    pub fn pool_table(
        &self,
        generation: u64,
        slot: u16,
    ) -> Option<skin_model::chart_image::ChartTable> {
        let pool = self
            .pool
            .as_ref()
            .filter(|p| p.generation() == generation)?;
        pool.table(slot, self.pool_chart_key()?)
    }

    pub fn write_pool(
        &mut self,
        generation: u64,
        slot: u16,
        stage: Option<&skin_model::chart_image::Fitted>,
        banner: Option<&skin_model::chart_image::Fitted>,
    ) -> Result<(), PoolWriteError> {
        if self.gpu.lost() {
            return Err(PoolWriteError::DeviceLost);
        }
        #[cfg(test)]
        let fault = self.pool_write_fault.take();
        #[cfg(not(test))]
        let fault = None;
        let pool = self
            .pool
            .as_mut()
            .filter(|p| p.generation() == generation)
            .ok_or(PoolWriteError::Stale)?;
        pool.write(&self.gpu, slot, stage, banner, fault)
    }

    fn stage_with(
        &mut self,
        kind: ScreenKind,
        bundle: &Arc<SkinBundle>,
        a: Option<&AttemptInput<'_>>,
        request: u64,
        stepped: bool,
    ) -> Result<Option<PreparedToken>, RenderError> {
        let deadline = self.ticket_deadline.take();
        if kind == ScreenKind::Result && self.result_disabled {
            return Err(RenderError::ResultDisabled);
        }
        if kind == ScreenKind::Result {
            self.end_pages_upload();
        }
        if self
            .staging_creation
            .as_ref()
            .is_some_and(|c| c.t.id == request && c.kind == kind)
        {
            return self.resume_staging(kind, bundle, a, request, stepped);
        }
        if self
            .stage_failed
            .as_ref()
            .is_some_and(|(r, _)| *r == request)
            || self
                .pending
                .as_ref()
                .is_some_and(|p| p.token.request == request && p.token.kind == kind)
        {
            return self.staging_answer(request);
        }
        if self.room_waits(kind, bundle) {
            return Err(RenderError::RoomPending { kind });
        }
        let own = !self
            .committed_installation(kind)
            .is_some_and(|i| Arc::ptr_eq(i.bundle(), bundle));
        let entry = self.begin_staging(request, kind, own)?;
        self.stage_failed = None;
        if own
            && stepped
            && kind == ScreenKind::Play
            && self.committed_atlas(kind) != Some(bundle.atlas_id())
        {
            self.staging_entry = entry;
            let started = self.start_staging_creation(kind, bundle, request, entry, deadline);
            self.staging_entry = None;
            match started {
                Ok(true) => return Ok(None),
                Ok(false) => {}
                Err(e) => {
                    if let Some(i) = entry {
                        self.retire.release(i);
                    }
                    return Err(e);
                }
            }
        }
        self.staging_entry = entry;
        let staged = self.stage_on(kind, bundle, a, request, entry, stepped);
        self.staging_entry = None;
        if staged.is_err()
            && let Some(i) = entry
        {
            self.retire.release(i);
        }
        staged?;
        self.staging_answer(request)
    }

    fn start_staging_creation(
        &mut self,
        kind: ScreenKind,
        bundle: &Arc<SkinBundle>,
        request: u64,
        entry: Option<usize>,
        deadline: Option<Deadline>,
    ) -> Result<bool, RenderError> {
        if !matches!(self.creation_path, crate::residency::Path::Async(_)) {
            return Ok(false);
        }
        let Some(key) = self.native_key(bundle.atlas_pages()) else {
            return Ok(false);
        };
        self.admit_bundle(kind, bundle)?;
        let charge = self.candidate_charge(kind, bundle);
        match self.start_creation(key, request, charge, deadline)? {
            creation::Started::Async(t) => {
                self.staging_creation = Some(creation::StagingCreation {
                    kind,
                    bundle: Arc::clone(bundle),
                    entry,
                    t,
                });
                Ok(true)
            }
            creation::Started::Sync => Ok(false),
        }
    }

    fn resume_staging(
        &mut self,
        kind: ScreenKind,
        bundle: &Arc<SkinBundle>,
        a: Option<&AttemptInput<'_>>,
        request: u64,
        stepped: bool,
    ) -> Result<Option<PreparedToken>, RenderError> {
        let now = self.creation_now();
        let Some(seen) = self.staging_creation.as_ref().map(|c| self.seen(&c.t, now)) else {
            return Ok(None);
        };
        if let Some(e) = self.creation_end(seen, self.gpu.lost()) {
            self.end_staging_creation(e);
            return self.staging_answer(request);
        }
        match seen {
            creation::Seen::Pending | creation::Seen::TimedOut | creation::Seen::Removed => {
                Ok(None)
            }
            creation::Seen::Ready => {
                let Some(c) = self.staging_creation.take() else {
                    return Ok(None);
                };
                if !Arc::ptr_eq(&c.bundle, bundle) {
                    let entry = c.entry;
                    self.retire_ticket(c.t, entry, c.kind);
                    return Err(RenderError::Superseded {
                        request,
                        newer: self.requested,
                    });
                }
                let entry = c.entry;
                self.import(c.t);
                self.staging_entry = entry;
                let staged = self.stage_on(kind, bundle, a, request, entry, stepped);
                self.staging_entry = None;
                self.import_texture = None;
                if staged.is_err()
                    && let Some(i) = entry
                {
                    self.retire.release(i);
                }
                staged?;
                self.staging_answer(request)
            }
        }
    }

    fn staging_answer(&mut self, request: u64) -> Result<Option<PreparedToken>, RenderError> {
        if self
            .stage_failed
            .as_ref()
            .is_some_and(|(r, _)| *r == request)
            && let Some((_, e)) = self.stage_failed.take()
        {
            return Err(e);
        }
        match &self.pending {
            Some(p) if p.token.request == request => Ok((!p.stepping()).then_some(p.token)),
            _ => Err(RenderError::Superseded {
                request,
                newer: self.requested,
            }),
        }
    }

    fn stage_on(
        &mut self,
        kind: ScreenKind,
        bundle: &Arc<SkinBundle>,
        a: Option<&AttemptInput<'_>>,
        request: u64,
        entry: Option<usize>,
        stepped: bool,
    ) -> Result<PreparedToken, RenderError> {
        if a.is_some() {
            self.text_report = TextReport::default();
        }
        self.admit_bundle(kind, bundle)?;
        #[cfg(feature = "dev-tools")]
        let p_res = crate::probe::Span::start();
        let installed = self
            .committed_installation(kind)
            .filter(|i| Arc::ptr_eq(i.bundle(), bundle))
            .cloned();
        let (installation, mut res) = match installed {
            Some(i) => (i, PendingRes::Installed),
            None if self.committed_atlas(kind) == Some(bundle.atlas_id()) => {
                let (staging, instances) = self.layout_for(bundle, !stepped)?;
                (
                    Installation::new(Arc::clone(bundle)),
                    PendingRes::Layout {
                        staging: Box::new(staging),
                        instances,
                        bind: None,
                    },
                )
            }
            None => (
                Installation::new(Arc::clone(bundle)),
                PendingRes::Own(Box::new(self.resources_for(kind, bundle, stepped)?)),
            ),
        };
        let writes = match &res {
            PendingRes::Own(r) if stepped => Some(skin_atlas::AtlasWrites::new(
                Arc::clone(bundle.atlas_pages()),
                &r.atlas,
            )),
            _ => None,
        };
        let pool = (kind == ScreenKind::Selection && !matches!(res, PendingRes::Installed))
            .then(|| self.stage_pool(bundle, &mut res));
        #[cfg(feature = "dev-tools")]
        {
            use crate::probe::{cmark, us};
            cmark!(
                "st",
                "path",
                match &res {
                    PendingRes::Installed => 0,
                    PendingRes::Layout { .. } => 1,
                    PendingRes::Own(_) => 2,
                    _ => 3,
                }
            );
            cmark!("st", "resources_us", us(p_res.elapsed()));
        }
        let token = PreparedToken {
            request,
            device: self.id,
            kind,
        };
        let mut skin = DeclSkin::of(&installation);
        let (text, text_up) = match a {
            Some(a) => match self.prepare_staged(&mut skin, &mut res, bundle, a, stepped) {
                Ok(text) => text,
                Err(e) => {
                    self.retire_candidate(Pending {
                        token,
                        skin: Some(skin),
                        pages: None,
                        res,
                        text: Holder::default(),
                        loading: Holder::default(),
                        chart: None,
                        pool,
                        entry,
                        writes: None,
                        text_up: None,
                    });
                    return Err(e);
                }
            },
            None => (Holder::default(), None),
        };
        self.pending = Some(Pending {
            token,
            skin: Some(skin),
            pages: None,
            res,
            text,
            loading: Holder::default(),
            chart: None,
            pool,
            entry,
            writes,
            text_up,
        });
        #[cfg(test)]
        self.text_hooks.steps.push(text_upload::Step::StageReturned);
        Ok(token)
    }

    fn prepare_staged(
        &mut self,
        skin: &mut DeclSkin,
        res: &mut PendingRes,
        bundle: &Arc<SkinBundle>,
        a: &AttemptInput<'_>,
        stepped: bool,
    ) -> Result<(Holder, Option<StagingText>), RenderError> {
        let a = AttemptInput {
            target: self.target(),
            ..*a
        };
        #[cfg(feature = "dev-tools")]
        let p_prep = crate::probe::Span::start();
        skin.prepare(&self.gpu, &a).map_err(RenderError::Skin)?;
        skin.set_bga_images(Arc::clone(&self.bga_table));
        #[cfg(feature = "dev-tools")]
        {
            use crate::probe::{cmark, us};
            cmark!("st", "skin_prepare_us", us(p_prep.elapsed()));
        }
        #[cfg(feature = "dev-tools")]
        let p_text = {
            let p = crate::probe::Span::start();
            move || {
                use crate::probe::{cmark, us};
                cmark!("st", "text_total_us", us(p.elapsed()));
            }
        };
        let Some(producer) = bundle.text_producer() else {
            #[cfg(feature = "dev-tools")]
            p_text();
            return Ok((Holder::default(), None));
        };
        if stepped {
            #[cfg(feature = "dev-tools")]
            p_text();
            return Ok((
                Holder::default(),
                Some(StagingText {
                    requests: bundle
                        .skin()
                        .text_requests(a.text, a.target, &Layout::AUTHOR),
                    slots: bundle.skin().text_slots(),
                    upload: None,
                }),
            ));
        }
        if !matches!(res, PendingRes::Own(_)) {
            self.finish_loading_now();
        }
        let (atlas, cache, held) = match res {
            PendingRes::Own(r) => (&r.atlas, &mut r.text_cache, Vec::<&Holder>::new()),
            _ => (
                &self.atlas,
                &mut self.text_cache,
                vec![&self.installed_text, &self.installed_loading],
            ),
        };
        let prepared = text_upload::prepare(
            text_upload::Prepare {
                gpu: &self.gpu,
                atlas,
                cache,
                scratch: &mut self.text_scratch,
                producer: producer.as_ref(),
                scope: bundle.text_scope(),
                held: &held,
                #[cfg(test)]
                hooks: &mut self.text_hooks,
                #[cfg(feature = "dev-tools")]
                wait_fault: &mut self.text_wait_fault,
            },
            &bundle
                .skin()
                .text_requests(a.text, a.target, &Layout::AUTHOR),
            bundle.skin().text_slots(),
        );
        let (table, holder, report) = prepared?;
        self.text_report = report;
        skin.attach_text(table).map_err(RenderError::Skin)?;
        #[cfg(feature = "dev-tools")]
        p_text();
        Ok((holder, None))
    }

    fn stage_pool(&self, bundle: &SkinBundle, res: &mut PendingRes) -> StagedPool {
        let grid = self.pool_grid_for(bundle);
        let none = |grid| StagedPool {
            grid,
            pool: None,
            owed: false,
            decided: 0,
        };
        if grid.is_none() && (matches!(res, PendingRes::Own(_)) || self.pool.is_none()) {
            return none(grid);
        }
        let used = self.needed(
            ScreenKind::Selection,
            self.candidate_charge(ScreenKind::Selection, bundle),
        );
        let atlas = match &*res {
            PendingRes::Own(r) => Some(&r.atlas),
            PendingRes::Layout { .. } => self.selection_slot().map(|s| &s.resources.atlas),
            PendingRes::Installed | PendingRes::Pages(_) => None,
        };
        let Some(atlas) = atlas else {
            return none(grid);
        };
        let layers = grid.map(|g| Self::fitting_layers(&g, used));
        let owed = layers.is_some() && self.retire.pool_held();
        let made = match (grid, layers) {
            (Some(g), Some(layers)) if !owed => self.make_pool(g, layers, atlas),
            _ => None,
        };
        let (pool, bind) = match made {
            Some((pool, bind)) => (Some(pool), bind),
            None => (None, self.bindings.bind(self.gpu.device(), atlas, None)),
        };
        match res {
            PendingRes::Own(r) => {
                r.atlas_bind = bind;
            }
            PendingRes::Layout { bind: b, .. } => *b = Some(bind),
            PendingRes::Installed | PendingRes::Pages(_) => {}
        }
        StagedPool {
            grid,
            pool,
            owed,
            decided: if owed { layers.unwrap_or(0) } else { 0 },
        }
    }

    #[must_use]
    pub const fn text_report(&self) -> &TextReport {
        &self.text_report
    }

    fn resources_for(
        &mut self,
        kind: ScreenKind,
        bundle: &Arc<SkinBundle>,
        stepped: bool,
    ) -> Result<Resources, RenderError> {
        let staging = self.staging_for(bundle)?;
        let (atlas, atlas_bind, buffer, text_cache) = self.upload_array(
            bundle.atlas_pages(),
            Some(staging.instance_capacity()),
            stepped,
        )?;
        let (text_cache, labels) = if kind == ScreenKind::Decision {
            let region = atlas
                .text_layer()
                .map(|layer| LabelRegion::new(atlas.side(), layer));
            (TextCache::none(), region)
        } else {
            (text_cache, None)
        };
        #[expect(
            clippy::expect_used,
            reason = "upload_array makes the instance buffer it is given a size for"
        )]
        let instances = buffer.expect("an instance buffer was asked for");
        Ok(Resources {
            id: self.next_resources_id(),
            atlas,
            atlas_bind,
            staging,
            instances,
            text_cache,
            labels,
        })
    }

    fn upload_array(
        &mut self,
        pages: &PackedPages,
        instances: Option<usize>,
        stepped: bool,
    ) -> Result<
        (
            AtlasTexture,
            wgpu::BindGroup,
            Option<wgpu::Buffer>,
            TextCache,
        ),
        RenderError,
    > {
        #[cfg(any(test, feature = "dev-tools"))]
        {
            self.atlas_uploads += 1;
        }
        #[cfg(any(test, feature = "dev-tools"))]
        let began = Instant::now();
        #[cfg(feature = "dev-tools")]
        let p_began = crate::probe::Span::at(began);
        #[cfg(feature = "dev-tools")]
        crate::probe::cmark!("up", "t0", 0);
        #[cfg(any(test, feature = "dev-tools"))]
        let done = Arc::new(std::sync::OnceLock::new());
        #[cfg(any(test, feature = "dev-tools"))]
        let mut submitted = began;
        #[cfg(feature = "dev-tools")]
        let mut p_submitted = p_began;
        let device = self.gpu.device();
        let levels = page_levels(pages);
        let upload = AtlasPages {
            side: pages.side(),
            pages: &levels,
            text_layer: pages.text_layer().is_some(),
            chart_layer: pages.chart_layer().is_some(),
        };
        let layers =
            skin_atlas::check_pages(&upload, &device.limits()).map_err(RenderError::Atlas)?;
        let imported = self
            .import_texture
            .take()
            .filter(|(k, _)| k.side == upload.side && k.layers == layers)
            .map(|(_, t)| t);
        let was_imported = imported.is_some();
        #[cfg(test)]
        if stepped && !was_imported {
            self.sync_creations += 1;
        }
        #[cfg(feature = "dev-tools")]
        let mut p_bind = Duration::ZERO;
        #[cfg(feature = "dev-tools")]
        let mut p_submit = Duration::ZERO;
        #[cfg(feature = "dev-tools")]
        let p_scope0 = crate::probe::Span::start();
        let ((atlas, atlas_bind, buffer), refused) = skin_atlas::scoped(device, || {
            let atlas = if stepped {
                AtlasTexture::create(&self.gpu, &upload, layers, imported)
            } else {
                AtlasTexture::upload(&self.gpu, &upload, layers)
            };
            #[cfg(feature = "dev-tools")]
            let p_b = crate::probe::Span::start();
            let bind = self.bindings.bind(device, &atlas, None);
            #[cfg(feature = "dev-tools")]
            crate::probe::cmark!("up", "bind_only_us", crate::probe::us(p_b.elapsed()));
            #[cfg(test)]
            if let Some(fault) = self.atlas_fault {
                fault(&self.gpu);
            }
            let buffer = instances.map(|n| self.staged_buffer(n));
            #[cfg(feature = "dev-tools")]
            let p_s = crate::probe::Span::start();
            #[cfg(feature = "dev-tools")]
            {
                p_bind = p_b.until(p_s);
            }
            self.gpu.submit([]);
            #[cfg(feature = "dev-tools")]
            {
                p_submit = p_s.elapsed();
            }
            #[cfg(any(test, feature = "dev-tools"))]
            {
                submitted = Instant::now();
                #[cfg(feature = "dev-tools")]
                {
                    p_submitted = crate::probe::Span::at(submitted);
                }
                let done = Arc::clone(&done);
                self.gpu.queue().on_submitted_work_done(move || {
                    let _ = done.set(Instant::now());
                });
            }
            (atlas, bind, buffer)
        });
        #[cfg(feature = "dev-tools")]
        let p_scoped = p_scope0.elapsed();
        // wgpu can run an earlier completion callback inside this upload's submit.
        #[cfg(feature = "dev-tools")]
        let p_summary = |refused: bool| {
            if !crate::probe::on() {
                return;
            }
            use crate::probe::{CREATE_US, POP_US, WRITE_US, cmark, us};
            use std::sync::atomic::Ordering::Relaxed;
            let raw: usize = levels.iter().flatten().map(|l| l.len()).sum();
            cmark!("up", "begin", 0);
            cmark!(
                "up",
                "raw_bytes",
                i64::try_from(raw + (crate::atlas::ATLAS_SIZE as usize).pow(2) * 4).unwrap_or(-1)
            );
            cmark!(
                "up",
                "staged_bytes",
                i64::try_from(atlas.upload_bytes()).unwrap_or(-1)
            );
            cmark!(
                "up",
                "gpu_bytes",
                i64::try_from(atlas.bytes()).unwrap_or(-1)
            );
            cmark!(
                "up",
                "pages",
                i64::try_from(pages.pages().len()).unwrap_or(-1)
            );
            cmark!("up", "levels", i64::from(atlas.levels()));
            cmark!("up", "side", i64::from(atlas.side()));
            cmark!("up", "layers", i64::from(atlas.layers()));
            cmark!("up", "create_us", CREATE_US.load(Relaxed));
            cmark!("up", "write_us", WRITE_US.load(Relaxed));
            cmark!("up", "bind_buf_us", us(p_bind));
            cmark!("up", "submit_us", us(p_submit));
            cmark!("up", "scope_pop_us", POP_US.load(Relaxed));
            cmark!("up", "scoped_total_us", us(p_scoped));
            cmark!("up", "refused", i64::from(refused));
        };
        if !was_imported {
            self.note_heavy();
        }
        if let Some(e) = refused {
            #[cfg(feature = "dev-tools")]
            p_summary(true);
            self.retire_refused(pages, atlas, atlas_bind, buffer);
            return Err(RenderError::Atlas(UploadError::Device(e)));
        }
        #[cfg(feature = "dev-tools")]
        let mut p_wait = std::time::Duration::ZERO;
        let p_waited = if stepped {
            Ok(())
        } else {
            #[cfg(feature = "dev-tools")]
            crate::probe::cmark!("up", "wait_begin", 0);
            #[cfg(feature = "dev-tools")]
            let p_span = crate::probe::Span::start();
            let waited = wait_for_gpu(&self.gpu);
            #[cfg(feature = "dev-tools")]
            {
                p_wait = p_span.elapsed();
                crate::probe::cmark!("up", "wait_end", 0);
            }
            waited
        };
        #[cfg(feature = "dev-tools")]
        {
            use crate::probe::{cmark, us};
            let (wait, total) = (p_wait, p_began.elapsed());
            p_summary(false);
            cmark!("up", "gpu_wait_us", us(wait));
            cmark!("up", "total_us", us(total));
            crate::probe::mem(self.gpu.device(), "up:mem:l", "up:mem:n", "up:mem:r");
        }
        p_waited?;
        #[cfg(feature = "dev-tools")]
        if crate::probe::on() {
            crate::probe::await_first_use(crate::probe::array_key(atlas.texture()));
        }
        #[cfg(any(test, feature = "dev-tools"))]
        {
            #[cfg(feature = "dev-tools")]
            let written = p_began.until(p_submitted);
            #[cfg(not(feature = "dev-tools"))]
            let written = submitted.saturating_duration_since(began);
            self.upload_timing = Some(UploadTiming {
                written,
                done: done.get().map(|d| d.saturating_duration_since(submitted)),
            });
        }
        let text_cache = pages
            .text_layer()
            .map_or_else(TextCache::none, |layer| TextCache::new(atlas.side(), layer));
        Ok((atlas, atlas_bind, buffer, text_cache))
    }

    fn retire_refused(
        &mut self,
        pages: &PackedPages,
        atlas: AtlasTexture,
        atlas_bind: wgpu::BindGroup,
        instances: Option<wgpu::Buffer>,
    ) {
        let at = self.staging_entry.filter(|&i| self.retire.is_reserved(i));
        let kind = match at.and_then(|i| self.retire.hold_of(i)) {
            Some(Hold::Staging(kind) | Hold::Standing(kind)) => kind,
            _ => ScreenKind::Play,
        };
        let f = Filled {
            id: Some(pages.id()),
            charge: pages_texels(pages),
            last_use: atlas.last_use(),
            ..Filled::new(
                Array::Refused {
                    atlas,
                    atlas_bind,
                    instances,
                },
                kind,
                Class::Other,
            )
        };
        self.retire_into(at, f);
    }

    fn staging_for(&self, bundle: &Arc<SkinBundle>) -> Result<Staging, RenderError> {
        let skin = bundle.skin();
        let (capacity, runs) = (
            skin.quad_capacity().max(MAX_SPRITES as u32),
            skin.run_capacity().max(MAX_SPRITES as u32),
        );
        let instances =
            usize::try_from(capacity.saturating_add(OVERLAY_SPRITES)).unwrap_or(usize::MAX);
        let max = self.gpu.device().limits().max_buffer_size;
        if instance_bytes(instances) > max {
            return Err(RenderError::Capacity {
                sprites: capacity,
                max,
            });
        }
        let mut staging = Staging::with_runs(capacity, runs, &skin.canvas(self.target()));
        staging.set_clips(bundle.clips().clone());
        Ok(staging)
    }

    fn layout_for(
        &self,
        bundle: &Arc<SkinBundle>,
        wait: bool,
    ) -> Result<(Staging, wgpu::Buffer), RenderError> {
        let staging = self.staging_for(bundle)?;
        let device = self.gpu.device();
        let (buffer, refused) = skin_atlas::scoped(device, || {
            let buffer = self.staged_buffer(staging.instance_capacity());
            self.gpu.submit([]);
            buffer
        });
        if let Some(e) = refused {
            return Err(RenderError::Atlas(UploadError::Device(e)));
        }
        if wait {
            wait_for_gpu(&self.gpu)?;
        }
        Ok((staging, buffer))
    }

    fn pages_for(&mut self, pages: &Arc<PackedPages>) -> Result<PagesRes, RenderError> {
        let (atlas, atlas_bind, _, text_cache) = self.upload_array(pages, None, false)?;
        Ok(PagesRes {
            pages: Arc::clone(pages),
            atlas,
            atlas_bind,
            text_cache,
        })
    }

    fn begin_staging(
        &mut self,
        request: u64,
        kind: ScreenKind,
        own: bool,
    ) -> Result<Option<usize>, RenderError> {
        let newer = self.requested;
        if request <= newer {
            return Err(RenderError::Superseded { request, newer });
        }
        let entry = if own {
            Some(self.reserve_room(Hold::Staging(kind), kind)?)
        } else {
            None
        };
        self.requested = request;
        self.drop_pending();
        Ok(entry)
    }

    pub fn install_pages(
        &mut self,
        kind: ScreenKind,
        pages: &Arc<PackedPages>,
        request: u64,
    ) -> Result<PreparedToken, RenderError> {
        if kind != ScreenKind::Result {
            return Err(RenderError::PagesKind { kind });
        }
        if self.result_disabled {
            return Err(RenderError::ResultDisabled);
        }
        self.end_pages_upload();
        let installed = self.committed_atlas(kind) == Some(pages.id());
        #[cfg(feature = "dev-tools")]
        crate::probe::mark("pg:already", i64::from(installed));
        let entry = self.begin_staging(request, kind, !installed)?;
        self.staging_entry = entry;
        let staged = self.install_pages_on(kind, pages, request, installed, entry);
        self.staging_entry = None;
        if staged.is_err()
            && let Some(i) = entry
        {
            self.retire.release(i);
        }
        staged
    }

    fn install_pages_on(
        &mut self,
        kind: ScreenKind,
        pages: &Arc<PackedPages>,
        request: u64,
        installed: bool,
        entry: Option<usize>,
    ) -> Result<PreparedToken, RenderError> {
        let res = if installed {
            PendingRes::Pages(None)
        } else {
            self.release(kind);
            self.admit_reclaiming(kind, pages_texels(pages))?;
            PendingRes::Pages(Some(Box::new(self.pages_for(pages)?)))
        };
        let token = PreparedToken {
            request,
            device: self.id,
            kind,
        };
        self.pending = Some(Pending {
            token,
            skin: None,
            pages: Some(Arc::clone(pages)),
            res,
            text: Holder::default(),
            loading: Holder::default(),
            chart: None,
            pool: None,
            entry,
            writes: None,
            text_up: None,
        });
        Ok(token)
    }

    fn release(&mut self, kind: ScreenKind) {
        #[cfg(feature = "dev-tools")]
        let p_some = crate::probe::on()
            && (Self::screen(kind)
                .and_then(|i| self.screens.get(i))
                .is_some_and(Option::is_some)
                || (kind == ScreenKind::Result && self.result_pages.is_some()));
        #[cfg(feature = "dev-tools")]
        if p_some {
            crate::probe::mem(self.gpu.device(), "rel:l0", "rel:n0", "rel:r0");
            if kind == ScreenKind::Result
                && let Some(p) = &self.result_pages
            {
                crate::probe::mark(
                    "rel:pages_strong",
                    i64::try_from(Arc::strong_count(&p.pages)).unwrap_or(-1),
                );
            }
        }
        #[cfg(feature = "dev-tools")]
        let p_t = crate::probe::Span::start();
        let slot = Self::screen(kind)
            .and_then(|i| self.screens.get_mut(i))
            .and_then(Option::take);
        #[cfg(feature = "dev-tools")]
        let p_slot_taken = p_t.elapsed();
        let pool = if kind == ScreenKind::Selection {
            self.pool_grid = None;
            self.owed = false;
            self.decided = 0;
            self.pool.take().map(|p| PoolPart {
                pool: p.retire(),
                bind: None,
            })
        } else {
            None
        };
        #[cfg(feature = "dev-tools")]
        let (p_pool_taken, p_pool_alone) = (p_t.elapsed(), slot.is_none() && pool.is_some());
        let pages = if kind == ScreenKind::Result {
            self.staged_result_text = None;
            self.result_pages.take()
        } else {
            None
        };
        #[cfg(feature = "dev-tools")]
        let p_pages_taken = p_t.elapsed();
        match slot {
            Some(s) => {
                let f = self.slot_retired(kind, s, pool, Class::Other);
                self.retire_standing(kind, f);
            }
            None => {
                if let Some(pool) = pool {
                    self.retire_standing(kind, Self::pool_retired(pool, Class::Other));
                }
            }
        }
        #[cfg(feature = "dev-tools")]
        let p_retired = p_t.elapsed();
        if let Some(p) = pages {
            self.retire_standing(kind, Self::pages_retired(kind, p, Class::Other));
        }
        #[cfg(feature = "dev-tools")]
        if p_some {
            use crate::probe::{mark, us};
            let retiring = p_retired.saturating_sub(p_pages_taken);
            let pool_taking = p_pool_taken.saturating_sub(p_slot_taken);
            let (p_slot, p_pool) = if p_pool_alone {
                (p_slot_taken, pool_taking + retiring)
            } else {
                (p_slot_taken + retiring, pool_taking)
            };
            let p_pages = p_pages_taken.saturating_sub(p_pool_taken)
                + p_t.elapsed().saturating_sub(p_retired);
            mark("rel:slot_us", us(p_slot));
            if kind == ScreenKind::Selection {
                mark("rel:pool_us", us(p_pool));
            }
            if kind == ScreenKind::Result {
                mark("rel:pages_us", us(p_pages));
            }
            crate::probe::mem(self.gpu.device(), "rel:l1", "rel:n1", "rel:r1");
            crate::probe::arm_post(8);
        }
    }

    fn slot_retired(
        &self,
        kind: ScreenKind,
        s: Slot,
        pool: Option<PoolPart>,
        class: Class,
    ) -> Filled {
        let bundle = s.installation.bundle();
        let id = Some(bundle.atlas_id());
        let pooled = pool.as_ref().map_or(0, |p| p.pool.texels());
        let charge = self.committed_charge(bundle).saturating_add(pooled);
        let pool_use = pool.as_ref().map_or(0, |p| p.pool.last_use);
        let last_use = s.resources.atlas.last_use().max(pool_use);
        Filled {
            pool,
            cpu: Some(CpuParts {
                installation: Some(s.installation),
                holders: [s.text, Holder::default()],
                ..CpuParts::default()
            }),
            id,
            charge,
            last_use,
            ..Filled::new(Array::Resources(s.resources), kind, class)
        }
    }

    fn pages_retired(kind: ScreenKind, p: PagesRes, class: Class) -> Filled {
        Filled {
            id: Some(p.pages.id()),
            charge: pages_texels(&p.pages),
            last_use: p.atlas.last_use(),
            cpu: Some(CpuParts {
                pages: Some(p.pages),
                ..CpuParts::default()
            }),
            ..Filled::new(
                Array::Pages {
                    atlas: p.atlas,
                    atlas_bind: p.atlas_bind,
                    text_cache: p.text_cache,
                },
                kind,
                class,
            )
        }
    }

    fn pool_retired(pool: PoolPart, class: Class) -> Filled {
        Filled {
            charge: pool.pool.texels(),
            last_use: pool.pool.last_use,
            pool: Some(pool),
            ..Filled::new(Array::None, ScreenKind::Selection, class)
        }
    }

    fn retire_standing(&mut self, kind: ScreenKind, f: Filled) {
        let at = self
            .retire
            .reserved(Hold::Standing(kind))
            .or_else(|| self.retire.reserve(Hold::Standing(kind)));
        self.retire_into(at, f);
    }

    fn retire_into(&mut self, at: Option<usize>, f: Filled) {
        let f = match at {
            Some(i) => match self.retire.fill(i, f) {
                Ok(()) => return,
                Err(f) => f,
            },
            None => f,
        };
        if f.last_use > self.gpu.seen() {
            if f.last_use > self.gpu.latest() {
                let _ = self.gpu.submit([]);
            }
            let _ = wait_for_gpu(&self.gpu);
        }
        if f.array.atlas().is_some() || f.pool.is_some() {
            self.note_heavy();
        }
        drop(f);
    }

    fn settle_carried_text(&mut self, pending: &mut Pending) {
        let token = pending.token;
        if let PendingRes::Own(r) = &mut pending.res
            && let Some(up) = self
                .result_text_up
                .as_mut()
                .filter(|u| u.own == Some(token))
            && let Some(u) = up.upload.take()
        {
            u.abort(&mut r.text_cache);
        }
        if token.kind == ScreenKind::Selection
            && let Some(up) = self.selection_text_up.as_mut()
            && !pending
                .skin
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(s.bundle(), &up.bundle))
            && let Some(Some(slot)) =
                Self::screen(ScreenKind::Selection).and_then(|i| self.screens.get_mut(i))
            && Arc::ptr_eq(slot.installation.bundle(), &up.bundle)
            && let Some(u) = up.upload.take()
        {
            u.abort(&mut slot.resources.text_cache);
        }
    }

    fn retire_candidate(&mut self, p: Pending) {
        let Pending {
            skin,
            pages,
            mut res,
            text,
            loading,
            pool,
            entry,
            text_up,
            ..
        } = p;
        if let Some(up) = text_up.and_then(|t| t.upload) {
            match &mut res {
                PendingRes::Own(r) => up.abort(&mut r.text_cache),
                _ => up.abort(&mut self.text_cache),
            }
        }
        let pool = pool.and_then(|s| s.pool).map(|p| PoolPart {
            pool: p.retire(),
            bind: None,
        });
        let pooled = pool.as_ref().map_or(0, |p| p.pool.texels());
        let pool_use = pool.as_ref().map_or(0, |p| p.pool.last_use);
        let kind =
            entry
                .and_then(|i| self.retire.hold_of(i))
                .map_or(ScreenKind::Play, |h| match h {
                    Hold::Staging(k) | Hold::Standing(k) => k,
                    Hold::PoolOp => ScreenKind::Selection,
                });
        let bundle_charge = skin.as_ref().map_or(0, |s| charge_of(s.bundle()));
        let bundle_id = skin.as_ref().map(|s| s.bundle().atlas_id());
        let (array, id, charge, last_use, pages) = match res {
            PendingRes::Installed | PendingRes::Pages(None) => {
                if let Some(i) = entry {
                    self.retire.release(i);
                }
                return;
            }
            PendingRes::Own(r) => {
                let last_use = r.atlas.last_use();
                (Array::Own(r), bundle_id, bundle_charge, last_use, pages)
            }
            PendingRes::Layout {
                staging,
                instances,
                bind,
            } => (
                Array::Layout {
                    staging: *staging,
                    instances,
                    bind,
                },
                None,
                0,
                0,
                pages,
            ),
            PendingRes::Pages(Some(p)) => {
                let PagesRes {
                    pages: held,
                    atlas,
                    atlas_bind,
                    text_cache,
                } = *p;
                let (id, charge, last_use) =
                    (Some(held.id()), pages_texels(&held), atlas.last_use());
                (
                    Array::Pages {
                        atlas,
                        atlas_bind,
                        text_cache,
                    },
                    id,
                    charge,
                    last_use,
                    pages.or(Some(held)),
                )
            }
        };
        let f = Filled {
            pool,
            cpu: Some(CpuParts {
                pages,
                staged: skin,
                holders: [text, loading],
                ..CpuParts::default()
            }),
            id,
            charge: charge.saturating_add(pooled),
            last_use: last_use.max(pool_use),
            ..Filled::new(array, kind, Class::Other)
        };
        self.retire_into(entry, f);
    }

    fn staged_buffer(&self, instances: usize) -> wgpu::Buffer {
        #[cfg(test)]
        if self.buffer_fault {
            return self.gpu.device().create_buffer(&wgpu::BufferDescriptor {
                label: Some("refused"),
                size: 4,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE,
                mapped_at_creation: false,
            });
        }
        instance_buffer(self.gpu.device(), instances)
    }

    pub fn commit(&mut self, token: PreparedToken) -> Result<(), CommitError> {
        if token.device != self.id {
            return Err(CommitError::Device);
        }
        if token.kind == ScreenKind::Result && self.result_disabled {
            return Err(CommitError::ResultDisabled);
        }
        if token.request <= self.committed {
            return Err(CommitError::Superseded {
                committed: self.committed,
                asked: token.request,
            });
        }
        let Some(staged) = self
            .pending
            .as_ref()
            .filter(|p| !p.stepping())
            .map(|p| p.token)
        else {
            return Err(CommitError::NothingStaged);
        };
        if staged.request != token.request {
            return Err(CommitError::Request {
                staged: staged.request,
                asked: token.request,
            });
        }
        if staged.kind != token.kind {
            return Err(CommitError::Kind {
                staged: staged.kind,
                asked: token.kind,
            });
        }
        let Some(mut pending) = self.pending.take() else {
            return Err(CommitError::NothingStaged);
        };
        self.settle_carried_text(&mut pending);
        self.committed = token.request;
        let target = self.target();
        let kind = token.kind;
        let entry = pending.entry;
        match Self::screen(kind) {
            None => {
                let staged_chart = pending.chart;
                let old = match pending.res {
                    PendingRes::Own(r) => {
                        let old = self.replace_resources(*r);
                        self.installed_loading = pending.loading;
                        Some(old)
                    }
                    _ => None,
                };
                self.installed_text = pending.text;
                let replaced = pending.skin.map(|skin| self.activate_decl_skin(skin));
                match old {
                    Some(old) => {
                        let (installation, skin) =
                            replaced.map_or((None, None), |(i, s)| (i, Some(s)));
                        let id = installation.as_ref().map(|i| i.bundle().atlas_id());
                        let charge = installation
                            .as_ref()
                            .map_or(0, |i| self.committed_charge(i.bundle()));
                        let f = Filled {
                            last_use: old.atlas.last_use(),
                            cpu: Some(CpuParts {
                                installation,
                                skin,
                                ..CpuParts::default()
                            }),
                            id,
                            charge,
                            ..Filled::new(Array::Resources(old), kind, Class::Replaced)
                        };
                        self.retire_standing(kind, f);
                        self.stand(entry, kind);
                    }
                    None => self.release_entry(entry),
                }
                if let Some(table) = staged_chart
                    && let Some(key) = self.chart_key()
                {
                    self.chart = Some(PublishedChart {
                        key,
                        table: table.keyed(key),
                    });
                    self.sync_chart();
                }
            }
            Some(i) => {
                let installation = pending.skin.as_ref().map(DeclSkin::installation);
                let result = kind == ScreenKind::Result;
                let mut old_pool = None;
                if let Some(staged) = pending.pool {
                    old_pool = self.pool.take().map(|p| PoolPart {
                        pool: p.retire(),
                        bind: None,
                    });
                    self.pool_grid = staged.grid;
                    self.pool = staged.pool;
                    self.owed = staged.owed;
                    self.decided = staged.decided;
                }
                let old = self.screens.get_mut(i).and_then(Option::take);
                let pages = if result {
                    self.result_pages.take()
                } else {
                    None
                };
                match (pending.res, installation) {
                    (PendingRes::Own(resources), Some(installation)) => {
                        let mut resources = *resources;
                        let canvas = installation.bundle().skin().canvas(target);
                        resources.staging.project(&canvas);
                        if let Some(slot) = self.screens.get_mut(i) {
                            *slot = Some(Slot {
                                installation,
                                resources,
                                text: Holder::default(),
                            });
                        }
                        match (old, pages) {
                            (Some(s), _) => {
                                let f = self.slot_retired(kind, s, old_pool, Class::Replaced);
                                self.retire_standing(kind, f);
                            }
                            (None, Some(p)) => {
                                let f = Self::pages_retired(kind, p, Class::Replaced);
                                self.retire_standing(kind, f);
                            }
                            (None, None) => {
                                if let Some(pool) = old_pool {
                                    self.retire_standing(
                                        kind,
                                        Self::pool_retired(pool, Class::Replaced),
                                    );
                                }
                            }
                        }
                        self.stand(entry, kind);
                    }
                    (
                        PendingRes::Layout {
                            mut staging,
                            instances,
                            bind,
                        },
                        Some(installation),
                    ) => {
                        let held = match (old, pages) {
                            (Some(s), _) => {
                                let (atlas_bind, replaced) = match bind {
                                    Some(b) => (b, Some(s.resources.atlas_bind)),
                                    None => (s.resources.atlas_bind, None),
                                };
                                let atlas_use = s.resources.atlas.last_use();
                                let (pool, bind) = match old_pool {
                                    Some(p) => (
                                        Some(PoolPart {
                                            bind: replaced,
                                            ..p
                                        }),
                                        None,
                                    ),
                                    None => (None, replaced),
                                };
                                let pool_use = pool.as_ref().map_or(0, |p| p.pool.last_use);
                                let f = Filled {
                                    charge: pool.as_ref().map_or(0, |p| p.pool.texels()),
                                    last_use: atlas_use.max(pool_use),
                                    pool,
                                    ..Filled::new(
                                        Array::Layout {
                                            staging: s.resources.staging,
                                            instances: s.resources.instances,
                                            bind,
                                        },
                                        kind,
                                        Class::Replaced,
                                    )
                                };
                                self.retire_standing(kind, f);
                                self.stand(entry, kind);
                                Some((
                                    s.resources.atlas,
                                    atlas_bind,
                                    s.resources.text_cache,
                                    s.resources.labels,
                                    s.text,
                                ))
                            }
                            (None, Some(p)) => {
                                self.release_entry(entry);
                                Some((p.atlas, p.atlas_bind, p.text_cache, None, Holder::default()))
                            }
                            (None, None) => {
                                self.release_entry(entry);
                                None
                            }
                        };
                        let canvas = installation.bundle().skin().canvas(target);
                        staging.project(&canvas);
                        if let (Some((atlas, atlas_bind, text_cache, labels, text)), Some(slot)) =
                            (held, self.screens.get_mut(i))
                        {
                            *slot = Some(Slot {
                                installation,
                                resources: Resources {
                                    id: 0,
                                    atlas,
                                    atlas_bind,
                                    staging: *staging,
                                    instances,
                                    text_cache,
                                    labels,
                                },
                                text,
                            });
                        }
                    }
                    (PendingRes::Pages(Some(p)), _) => {
                        self.staged_result_text = None;
                        self.result_pages = Some(*p);
                        self.stand(entry, kind);
                    }
                    (_, _) => {
                        if let Some(slot) = self.screens.get_mut(i) {
                            *slot = old;
                        }
                        if result {
                            self.result_pages = pages;
                        }
                        self.release_entry(entry);
                    }
                }
            }
        }
        Ok(())
    }

    fn stand(&mut self, entry: Option<usize>, kind: ScreenKind) {
        if let Some(i) = entry {
            self.retire.rehold(i, Hold::Standing(kind));
        }
    }

    fn release_entry(&mut self, entry: Option<usize>) {
        if let Some(i) = entry {
            self.retire.release(i);
        }
    }

    fn activate_decl_skin(&mut self, skin: DeclSkin) -> (Option<Installation>, Box<dyn PlaySkin>) {
        let installed = self.installed.replace(skin.installation());
        let replaced = std::mem::replace(&mut self.skin, Box::new(skin));
        self.skin.set_bga_images(Arc::clone(&self.bga_table));
        self.refused = None;
        self.loading_refused = None;
        self.started = None;
        self.project();
        self.sync_chart();
        (installed, replaced)
    }

    fn replace_resources(&mut self, r: Resources) -> Resources {
        let old = Resources {
            id: self.resources,
            atlas: std::mem::replace(&mut self.atlas, r.atlas),
            atlas_bind: std::mem::replace(&mut self.atlas_bind, r.atlas_bind),
            staging: std::mem::replace(&mut self.staging, r.staging),
            instances: std::mem::replace(&mut self.instances, r.instances),
            text_cache: std::mem::replace(&mut self.text_cache, r.text_cache),
            labels: None,
        };
        self.installed_loading = Holder::default();
        self.resources = r.id;
        self.cancel_built();
        old
    }

    const fn cancel_built(&mut self) {
        self.started = None;
    }

    fn drop_pending(&mut self) {
        if let Some(p) = self.pending.take() {
            self.retire_candidate(p);
        }
        self.withdraw_staging_creation();
        self.drop_loading_upload(true);
    }

    const fn next_resources_id(&mut self) -> u64 {
        self.resource_ids += 1;
        self.resource_ids
    }

    pub fn discard(&mut self) {
        self.drop_pending();
    }

    pub fn restore(
        &mut self,
        kind: ScreenKind,
        installation: &Installation,
    ) -> Result<(), RenderError> {
        self.drop_pending();
        if kind == ScreenKind::Result && self.result_disabled {
            return Err(RenderError::ResultDisabled);
        }
        self.admit_bundle(kind, installation.bundle())?;
        let mut r = self.resources_for(kind, installation.bundle(), false)?;
        let pool = (kind == ScreenKind::Selection).then(|| {
            let grid = self.pool_grid_for(installation.bundle());
            let made = grid.and_then(|g| self.make_pool(g, 1, &r.atlas));
            let pool = made.map(|(pool, bind)| {
                r.atlas_bind = bind;
                pool
            });
            (grid, pool)
        });
        match Self::screen(kind) {
            None => {
                drop(self.replace_resources(r));
                self.installed_text = Holder::default();
                drop(self.activate_decl_skin(DeclSkin::of(installation)));
            }
            Some(i) => {
                if let Some(slot) = self.screens.get_mut(i) {
                    *slot = Some(Slot {
                        installation: installation.clone(),
                        resources: r,
                        text: Holder::default(),
                    });
                }
            }
        }
        if let Some((grid, pool)) = pool {
            self.pool_grid = grid;
            self.pool = pool;
            self.owed = false;
            self.decided = 0;
        }
        self.reserve_standing(kind);
        Ok(())
    }

    fn reserve_standing(&mut self, kind: ScreenKind) {
        if self.retire.reserved(Hold::Standing(kind)).is_none() {
            let _ = self.retire.reserve(Hold::Standing(kind));
        }
    }

    pub fn remove(&mut self, kind: ScreenKind) {
        if Self::screen(kind).is_none() {
            return;
        }
        if kind == ScreenKind::Result {
            self.end_pages_upload();
        }
        self.release(kind);
        if self.pending.as_ref().is_some_and(|p| p.token.kind == kind) {
            self.drop_pending();
        }
    }

    pub fn restore_pages(
        &mut self,
        kind: ScreenKind,
        pages: &Arc<PackedPages>,
    ) -> Result<(), RenderError> {
        self.drop_pending();
        if kind != ScreenKind::Result {
            return Err(RenderError::PagesKind { kind });
        }
        if self.result_disabled {
            return Err(RenderError::ResultDisabled);
        }
        self.end_pages_upload();
        self.release(kind);
        self.admit_reclaiming(kind, pages_texels(pages))?;
        self.result_pages = Some(self.pages_for(pages)?);
        self.reserve_standing(kind);
        Ok(())
    }

    pub fn publish_chart_images(
        &mut self,
        target: ChartTarget,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        match target {
            ChartTarget::Committed => self.publish_committed_chart(images),
            ChartTarget::Staged(token) => {
                let Some(mut pending) = self.pending.take() else {
                    return Err(RenderError::ChartChanged);
                };
                let out = self.publish_staged_chart(&mut pending, token, images);
                self.pending = Some(pending);
                self.sync_staged_chart();
                out
            }
        }
    }

    fn publish_committed_chart(
        &mut self,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        use skin_model::chart_image::{ChartImage, ChartTable, ChartUv};
        let Some(installed) = self.installed.clone() else {
            return Err(RenderError::NoChartLayer);
        };
        let bundle = Arc::clone(installed.bundle());
        let (Some(layer), Some(at)) = (bundle.chart_layer(), self.atlas.chart_layer()) else {
            return Err(RenderError::NoChartLayer);
        };
        if u32::from(layer) != at {
            return Err(RenderError::NoChartLayer);
        }
        let Some(key) = self.chart_key() else {
            return Err(RenderError::DeviceLost);
        };
        let began = PublishedChart {
            key,
            table: ChartTable::ABSENT.keyed(key),
        };
        self.chart = None;
        self.sync_chart();
        #[cfg(test)]
        {
            self.chart_during_write = None;
            self.chart_submissions.clear();
            self.chart_waits = 0;
        }
        let side = self.atlas.side();
        let mut uvs = [None; 3];
        for (which, image) in ChartImage::ALL.into_iter().zip(images) {
            let Some(f) = image else {
                continue;
            };
            let uv = ChartUv::of(f, which, side, layer)
                .filter(|_| u32::try_from(f.levels().len()).ok() == Some(self.atlas.levels()));
            let Some(uv) = uv else {
                self.chart = Some(began);
                self.sync_chart();
                return Err(RenderError::ChartImage { which });
            };
            if let Some(slot) = uvs.get_mut(which.index()) {
                *slot = Some(uv);
            }
        }
        for (which, image) in ChartImage::ALL.into_iter().zip(images) {
            let (Some(f), Some((origin, _))) = (image, which.slot(side)) else {
                continue;
            };
            #[cfg(feature = "dev-tools")]
            let p_w = crate::probe::Span::start();
            let ((), refused) = skin_atlas::scoped(self.gpu.device(), || {
                for ((k, bytes), level) in (0_u32..).zip(f.levels()).zip(0..) {
                    let Some(size) = f.level_size(level) else {
                        continue;
                    };
                    crate::upload::write_unpaced(
                        &self.gpu,
                        &crate::upload::Band {
                            texture: self.atlas.texture(),
                            layer: at,
                            level: k,
                            origin: origin.map(|o| o >> k),
                            size,
                            bytes,
                        },
                    );
                }
                #[cfg(test)]
                {
                    self.chart_during_write = Some(installed.loading().chart_images());
                    self.chart_submissions.push((which, self.chart_waits));
                    if let Some(fault) = self.chart_fault.take() {
                        fault(&self.gpu);
                    }
                }
                let (n, _) = self.gpu.submit([]);
                self.atlas.mark(n);
            });
            #[cfg(feature = "dev-tools")]
            let p_v = crate::probe::Span::start();
            let waited = self.wait_chart();
            #[cfg(feature = "dev-tools")]
            crate::probe::chart_image(
                which.index(),
                || f.levels().iter().map(|l| l.len()).sum(),
                p_w,
                p_v,
            );
            if waited.is_err() || self.gpu.lost() {
                return Err(waited.err().unwrap_or(RenderError::DeviceLost));
            }
            if let Some(e) = refused {
                self.chart = Some(began);
                self.sync_chart();
                return Err(RenderError::Atlas(UploadError::Device(e)));
            }
        }
        let same = self.installed.as_ref().is_some_and(|i| {
            Arc::ptr_eq(i.bundle(), &bundle) && i.loading().same(installed.loading())
        }) && self.chart_key() == Some(key);
        if !same {
            return Err(RenderError::ChartChanged);
        }
        let [stage, back, banner] = uvs;
        let table = ChartTable::new(stage, back, banner).keyed(key);
        self.chart = Some(PublishedChart { table, ..began });
        self.sync_chart();
        if self.valid_chart() != Some(table) {
            return Err(RenderError::DeviceLost);
        }
        Ok(table)
    }

    fn publish_staged_chart(
        &mut self,
        pending: &mut Pending,
        token: PreparedToken,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        use skin_model::chart_image::{ChartImage, ChartTable, ChartUv};
        if pending.token != token {
            return Err(RenderError::ChartChanged);
        }
        let (PendingRes::Own(res), Some(skin)) = (&pending.res, &pending.skin) else {
            return Err(RenderError::NoChartLayer);
        };
        let bundle = Arc::clone(skin.installation().bundle());
        let staged_key = skin_model::chart_image::ChartKey {
            renderer: self.id,
            installation: skin.installation().loading().id(),
            atlas: bundle.atlas_id().0,
            generation: res.id,
        };
        let (Some(layer), Some(at)) = (bundle.chart_layer(), res.atlas.chart_layer()) else {
            return Err(RenderError::NoChartLayer);
        };
        if u32::from(layer) != at {
            return Err(RenderError::NoChartLayer);
        }
        if self.gpu.lost() {
            return Err(RenderError::DeviceLost);
        }
        pending.chart = None;
        let side = res.atlas.side();
        let mut uvs = [None; 3];
        for (which, image) in ChartImage::ALL.into_iter().zip(images) {
            let Some(f) = image else {
                continue;
            };
            let uv = ChartUv::of(f, which, side, layer)
                .filter(|_| u32::try_from(f.levels().len()).ok() == Some(res.atlas.levels()));
            let Some(uv) = uv else {
                pending.chart = Some(ChartTable::ABSENT);
                return Err(RenderError::ChartImage { which });
            };
            if let Some(slot) = uvs.get_mut(which.index()) {
                *slot = Some(uv);
            }
        }
        for (which, image) in ChartImage::ALL.into_iter().zip(images) {
            let (Some(f), Some((origin, _))) = (image, which.slot(side)) else {
                continue;
            };
            #[cfg(feature = "dev-tools")]
            let p_w = crate::probe::Span::start();
            let ((), refused) = skin_atlas::scoped(self.gpu.device(), || {
                for ((k, bytes), level) in (0_u32..).zip(f.levels()).zip(0..) {
                    let Some(size) = f.level_size(level) else {
                        continue;
                    };
                    crate::upload::write_unpaced(
                        &self.gpu,
                        &crate::upload::Band {
                            texture: res.atlas.texture(),
                            layer: at,
                            level: k,
                            origin: origin.map(|o| o >> k),
                            size,
                            bytes,
                        },
                    );
                }
                #[cfg(test)]
                if let Some(fault) = self.chart_fault.take() {
                    fault(&self.gpu);
                }
                let (n, _) = self.gpu.submit([]);
                res.atlas.mark(n);
            });
            #[cfg(feature = "dev-tools")]
            let p_v = crate::probe::Span::start();
            let waited = self.wait_chart();
            #[cfg(feature = "dev-tools")]
            crate::probe::chart_image(
                which.index(),
                || f.levels().iter().map(|l| l.len()).sum(),
                p_w,
                p_v,
            );
            if waited.is_err() || self.gpu.lost() {
                return Err(waited.err().unwrap_or(RenderError::DeviceLost));
            }
            if let Some(e) = refused {
                pending.chart = Some(ChartTable::ABSENT);
                return Err(RenderError::Atlas(UploadError::Device(e)));
            }
        }
        let [stage, back, banner] = uvs;
        let table = ChartTable::new(stage, back, banner).keyed(staged_key);
        pending.chart = Some(table);
        Ok(table)
    }

    pub fn begin_chart_upload(
        &mut self,
        target: ChartTarget,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
    ) -> Result<ChartUpload, RenderError> {
        use skin_model::chart_image::{ChartImage, ChartTable, ChartUv};
        let (layer, at, side, levels) = match target {
            ChartTarget::Committed => {
                let Some(installed) = self.installed.as_ref() else {
                    return Err(RenderError::NoChartLayer);
                };
                (
                    installed.bundle().chart_layer(),
                    self.atlas.chart_layer(),
                    self.atlas.side(),
                    self.atlas.levels(),
                )
            }
            ChartTarget::Staged(token) => {
                let Some(p) = self.pending.as_ref().filter(|p| p.token == token) else {
                    return Err(RenderError::ChartChanged);
                };
                let (PendingRes::Own(res), Some(skin)) = (&p.res, &p.skin) else {
                    return Err(RenderError::NoChartLayer);
                };
                (
                    skin.installation().bundle().chart_layer(),
                    res.atlas.chart_layer(),
                    res.atlas.side(),
                    res.atlas.levels(),
                )
            }
        };
        let (Some(layer), Some(at)) = (layer, at) else {
            return Err(RenderError::NoChartLayer);
        };
        if u32::from(layer) != at {
            return Err(RenderError::NoChartLayer);
        }
        let key = match target {
            ChartTarget::Committed => self.chart_key(),
            ChartTarget::Staged(token) => self.staged_chart_key(token),
        };
        let Some(key) = key else {
            return Err(RenderError::DeviceLost);
        };
        self.set_chart_table(target, key, None);
        let mut uvs = [None; 3];
        for (which, image) in ChartImage::ALL.into_iter().zip(images) {
            let Some(f) = image else {
                continue;
            };
            let uv = ChartUv::of(f, which, side, layer)
                .filter(|_| u32::try_from(f.levels().len()).ok() == Some(levels));
            let Some(uv) = uv else {
                self.set_chart_table(target, key, Some(ChartTable::ABSENT.keyed(key)));
                return Err(RenderError::ChartImage { which });
            };
            if let Some(slot) = uvs.get_mut(which.index()) {
                *slot = Some(uv);
            }
        }
        let mut up = ChartUpload {
            target,
            result: None,
            key,
            at,
            side,
            uvs,
            image: 0,
            level: 0,
            row: 0,
        };
        up.settle(images);
        Ok(up)
    }

    fn set_chart_table(
        &mut self,
        target: ChartTarget,
        key: skin_model::chart_image::ChartKey,
        table: Option<skin_model::chart_image::ChartTable>,
    ) {
        match target {
            ChartTarget::Committed => {
                self.chart = table.map(|table| PublishedChart { key, table });
                self.sync_chart();
            }
            ChartTarget::Staged(token) => {
                if let Some(p) = self.pending.as_mut().filter(|p| p.token == token) {
                    p.chart = table;
                }
                self.sync_staged_chart();
            }
        }
    }

    fn chart_current(&self, up: &ChartUpload) -> bool {
        if let Some((target, _)) = up.result {
            return self.result_chart_live(target) == Some(up.key);
        }
        let live = match up.target {
            ChartTarget::Committed => self.chart_key(),
            ChartTarget::Staged(token) => self.staged_chart_key(token),
        };
        live == Some(up.key)
    }

    fn chart_stale(&self) -> RenderError {
        if self.gpu.lost() {
            RenderError::DeviceLost
        } else {
            RenderError::ChartChanged
        }
    }

    fn write_chart_band(
        &mut self,
        up: &mut ChartUpload,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
        gate: &mut dyn crate::UploadGate,
    ) -> ChartBand {
        #[cfg(test)]
        use skin_model::chart_image::ChartImage;
        use skin_model::chart_image::ChartTable;
        let texture = match (up.result, up.target) {
            (Some((target, _)), _) => match self.result_chart_array(target) {
                Ok((_, a)) => a.texture().clone(),
                Err(_) => return ChartBand::Ended(Err(RenderError::ChartChanged)),
            },
            (None, ChartTarget::Committed) => self.atlas.texture().clone(),
            (None, ChartTarget::Staged(_)) => match self.pending.as_ref().map(|p| &p.res) {
                Some(PendingRes::Own(r)) => r.atlas.texture().clone(),
                _ => return ChartBand::Ended(Err(RenderError::ChartChanged)),
            },
        };
        #[cfg(test)]
        let fault = self.chart_fault.take();
        #[cfg(test)]
        let which = ChartImage::ALL.get(up.image).copied();
        #[cfg(feature = "dev-tools")]
        let image = up.image;
        let gpu = &self.gpu;
        let (written, refused) = skin_atlas::scoped(gpu.device(), || {
            let staged = up.write(gpu, &texture, images, gate)?;
            #[cfg(test)]
            if let Some(fault) = fault {
                fault(gpu);
            }
            Ok((gpu.submit([]), staged))
        });
        let ((number, index), staged) = match written {
            Ok(w) => w,
            Err(crate::Refused::Past) => return ChartBand::Deferred,
            Err(crate::Refused::Stale) => return ChartBand::Ended(Err(self.chart_stale())),
        };
        match (up.result, up.target) {
            (Some((target, _)), _) => {
                if let Ok((_, a)) = self.result_chart_array(target) {
                    a.mark(number);
                }
            }
            (None, ChartTarget::Committed) => self.atlas.mark(number),
            (None, ChartTarget::Staged(_)) => {
                if let Some(PendingRes::Own(r)) = self.pending.as_ref().map(|p| &p.res) {
                    r.atlas.mark(number);
                }
            }
        }
        self.step = Some(crate::upload::InFlight::register(
            &self.gpu,
            index,
            staged,
            if up.result.is_some() {
                crate::Payload::Staging
            } else {
                crate::Payload::Chart
            },
        ));
        #[cfg(feature = "dev-tools")]
        {
            self.chart_bands += 1;
            if up.result.is_some() && crate::probe::on() {
                let caller = crate::probe::set_caller(crate::probe::RESULT);
                crate::probe::cmark!("ci", "image", i64::try_from(image).unwrap_or(-1));
                crate::probe::cmark!("ci", "bytes", i64::try_from(staged).unwrap_or(-1));
                crate::probe::set_caller(caller);
            }
        }
        #[cfg(test)]
        if let Some(which) = which {
            self.chart_submissions.push((which, self.chart_waits));
        }
        if let Some(e) = refused {
            match up.result {
                Some((target, _)) => {
                    if let Some(a) = self.result_chart_array_mut(target) {
                        a.set_chart_set(None);
                    }
                }
                None => {
                    self.set_chart_table(up.target, up.key, Some(ChartTable::ABSENT.keyed(up.key)))
                }
            }
            return ChartBand::Ended(Err(RenderError::Atlas(UploadError::Device(e))));
        }
        ChartBand::Stepped
    }

    fn finish_chart(
        &mut self,
        up: &ChartUpload,
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        use skin_model::chart_image::ChartTable;
        let [stage, back, banner] = up.uvs;
        let table = ChartTable::new(stage, back, banner).keyed(up.key);
        if let Some((target, set)) = up.result {
            if let Some(a) = self.result_chart_array_mut(target) {
                a.set_chart_set(Some(set));
            }
            return Ok(table);
        }
        self.set_chart_table(up.target, up.key, Some(table));
        if up.target == ChartTarget::Committed && self.valid_chart() != Some(table) {
            return Err(RenderError::DeviceLost);
        }
        Ok(table)
    }

    pub fn publish_chart_absent(
        &mut self,
        target: ChartTarget,
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        use skin_model::chart_image::ChartTable;
        match target {
            ChartTarget::Committed => {
                if self.installed.is_none() {
                    return Err(RenderError::NoChartLayer);
                }
                let Some(key) = self.chart_key() else {
                    return Err(RenderError::DeviceLost);
                };
                let table = ChartTable::ABSENT.keyed(key);
                self.chart = Some(PublishedChart { key, table });
                self.sync_chart();
                Ok(table)
            }
            ChartTarget::Staged(token) => match self.pending.as_mut() {
                Some(p) if p.token == token && self.gpu.lost() => Err(RenderError::DeviceLost),
                Some(p) if p.token == token => {
                    p.chart = Some(ChartTable::ABSENT);
                    self.sync_staged_chart();
                    Ok(ChartTable::ABSENT)
                }
                _ => Err(RenderError::ChartChanged),
            },
        }
    }

    fn sync_staged_chart(&mut self) {
        let Some(p) = self.pending.as_ref() else {
            return;
        };
        if p.token.kind != ScreenKind::Play || !matches!(p.res, PendingRes::Own(_)) {
            return;
        }
        let key = self.staged_chart_key(p.token);
        if let Some(skin) = &p.skin {
            let table = p.chart.zip(key).map(|(t, k)| t.keyed(k));
            skin.installation().loading().set_chart_images(table);
        }
    }

    pub fn write_result_chart(
        &mut self,
        target: ResultChartTarget,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
        set: u64,
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        if self.gpu.lost() {
            return Err(RenderError::DeviceLost);
        }
        let mut pending = self.pending.take();
        let out = self.write_result_chart_in(pending.as_mut(), target, images, set);
        self.pending = pending;
        out
    }

    fn write_result_chart_in(
        &mut self,
        pending: Option<&mut Pending>,
        target: ResultChartTarget,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
        set: u64,
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        let renderer = self.id;
        #[cfg(any(test, feature = "dev-tools"))]
        let refuse = std::mem::take(&mut self.result_chart_refuse);
        #[cfg(not(any(test, feature = "dev-tools")))]
        let refuse = false;
        let seams = self.chart_seams(refuse);
        let slot = Self::screen(ScreenKind::Result)
            .and_then(|i| self.screens.get_mut(i))
            .and_then(Option::as_mut);
        let (installation, atlas) = match target {
            ResultChartTarget::Committed => match slot {
                Some(s) => (s.installation.clone(), &mut s.resources.atlas),
                None => return Err(RenderError::NoChartLayer),
            },
            ResultChartTarget::Staged(token) => {
                let Some(p) = pending.filter(|p| p.token == token) else {
                    return Err(RenderError::ChartChanged);
                };
                let Some(installation) = p.skin.as_ref().map(DeclSkin::installation) else {
                    return Err(RenderError::NoChartLayer);
                };
                let atlas = match &mut p.res {
                    PendingRes::Own(r) => &mut r.atlas,
                    PendingRes::Installed | PendingRes::Layout { .. } => {
                        match (slot, self.result_pages.as_mut()) {
                            (Some(s), _) => &mut s.resources.atlas,
                            (None, Some(p)) => &mut p.atlas,
                            (None, None) => return Err(RenderError::NoChartLayer),
                        }
                    }
                    PendingRes::Pages(_) => return Err(RenderError::NoChartLayer),
                };
                (installation, atlas)
            }
        };
        let (table, wrote) = write_chart_set(
            &self.gpu,
            renderer,
            &installation,
            atlas,
            images,
            set,
            seams,
        )?;
        #[cfg(any(test, feature = "dev-tools"))]
        {
            self.result_chart_writes += u64::from(wrote);
        }
        #[cfg(not(any(test, feature = "dev-tools")))]
        let _ = wrote;
        Ok(table)
    }

    pub fn begin_result_chart(
        &mut self,
        target: ResultChartTarget,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
        set: u64,
    ) -> Result<ResultChartBegin, RenderError> {
        use skin_model::chart_image::{ChartImage, ChartKey, ChartTable, ChartUv};
        if self.gpu.lost() {
            return Err(RenderError::DeviceLost);
        }
        #[cfg(any(test, feature = "dev-tools"))]
        let refuse = std::mem::take(&mut self.result_chart_refuse);
        let renderer = self.id;
        let (installation, atlas) = self.result_chart_array(target)?;
        let bundle = installation.bundle();
        let (Some(layer), Some(at)) = (bundle.chart_layer(), atlas.chart_layer()) else {
            return Err(RenderError::NoChartLayer);
        };
        if u32::from(layer) != at {
            return Err(RenderError::NoChartLayer);
        }
        let key = ChartKey {
            renderer,
            installation: installation.loading().id(),
            atlas: bundle.atlas_id().0,
            generation: atlas.serial(),
        };
        let (side, levels, held) = (atlas.side(), atlas.levels(), atlas.chart_set());
        let mut uvs = [None; 3];
        for (which, image) in ChartImage::ALL.into_iter().zip(images) {
            let Some(f) = image else {
                continue;
            };
            let uv = ChartUv::of(f, which, side, layer)
                .filter(|_| u32::try_from(f.levels().len()).ok() == Some(levels));
            let Some(uv) = uv else {
                if let Some(a) = self.result_chart_array_mut(target) {
                    a.set_chart_set(None);
                }
                return Err(RenderError::ChartImage { which });
            };
            if let Some(slot) = uvs.get_mut(which.index()) {
                *slot = Some(uv);
            }
        }
        if held == Some(set) {
            let [stage, back, banner] = uvs;
            return Ok(ResultChartBegin::Done(
                ChartTable::new(stage, back, banner).keyed(key),
            ));
        }
        if let Some(a) = self.result_chart_array_mut(target) {
            a.set_chart_set(None);
        }
        #[cfg(any(test, feature = "dev-tools"))]
        if refuse {
            return Err(RenderError::ChartImage {
                which: ChartImage::Stage,
            });
        }
        let mut up = ChartUpload {
            target: ChartTarget::Committed,
            result: Some((target, set)),
            key,
            at,
            side,
            uvs,
            image: 0,
            level: 0,
            row: 0,
        };
        up.settle(images);
        Ok(ResultChartBegin::Begun(up))
    }

    fn result_chart_array(
        &self,
        target: ResultChartTarget,
    ) -> Result<(Installation, &AtlasTexture), RenderError> {
        let slot = Self::screen(ScreenKind::Result)
            .and_then(|i| self.screens.get(i))
            .and_then(Option::as_ref);
        match target {
            ResultChartTarget::Committed => slot
                .map(|s| (s.installation.clone(), &s.resources.atlas))
                .ok_or(RenderError::NoChartLayer),
            ResultChartTarget::Staged(token) => {
                let p = self
                    .pending
                    .as_ref()
                    .filter(|p| p.token == token)
                    .ok_or(RenderError::ChartChanged)?;
                let installation = p
                    .skin
                    .as_ref()
                    .map(DeclSkin::installation)
                    .ok_or(RenderError::NoChartLayer)?;
                let atlas = match &p.res {
                    PendingRes::Own(r) => &r.atlas,
                    PendingRes::Installed | PendingRes::Layout { .. } => {
                        match (slot, self.result_pages.as_ref()) {
                            (Some(s), _) => &s.resources.atlas,
                            (None, Some(p)) => &p.atlas,
                            (None, None) => return Err(RenderError::NoChartLayer),
                        }
                    }
                    PendingRes::Pages(_) => return Err(RenderError::NoChartLayer),
                };
                Ok((installation, atlas))
            }
        }
    }

    fn result_chart_array_mut(&mut self, target: ResultChartTarget) -> Option<&mut AtlasTexture> {
        let i = Self::screen(ScreenKind::Result)?;
        let slot = self.screens.get_mut(i).and_then(Option::as_mut);
        match target {
            ResultChartTarget::Committed => slot.map(|s| &mut s.resources.atlas),
            ResultChartTarget::Staged(token) => {
                let p = self.pending.as_mut().filter(|p| p.token == token)?;
                match &mut p.res {
                    PendingRes::Own(r) => Some(&mut r.atlas),
                    PendingRes::Installed | PendingRes::Layout { .. } => match slot {
                        Some(s) => Some(&mut s.resources.atlas),
                        None => self.result_pages.as_mut().map(|p| &mut p.atlas),
                    },
                    PendingRes::Pages(_) => None,
                }
            }
        }
    }

    fn result_chart_live(
        &self,
        target: ResultChartTarget,
    ) -> Option<skin_model::chart_image::ChartKey> {
        let (installation, atlas) = self.result_chart_array(target).ok()?;
        (!self.gpu.lost()).then(|| skin_model::chart_image::ChartKey {
            renderer: self.id,
            installation: installation.loading().id(),
            atlas: installation.bundle().atlas_id().0,
            generation: atlas.serial(),
        })
    }

    fn chart_seams(&mut self, refuse: bool) -> ChartSeams {
        #[cfg(not(any(test, feature = "dev-tools")))]
        let _ = refuse;
        ChartSeams {
            #[cfg(any(test, feature = "dev-tools"))]
            refuse,
            #[cfg(test)]
            fault: self.chart_fault.take(),
        }
    }

    fn slot_chart_key(&self, kind: ScreenKind) -> Option<skin_model::chart_image::ChartKey> {
        let i = Self::screen(kind)?;
        let s = self.screens.get(i)?.as_ref()?;
        (!self.gpu.lost()).then(|| skin_model::chart_image::ChartKey {
            renderer: self.id,
            installation: s.installation.loading().id(),
            atlas: s.installation.bundle().atlas_id().0,
            generation: s.resources.atlas.serial(),
        })
    }

    #[must_use]
    pub fn result_chart_key(&self) -> Option<skin_model::chart_image::ChartKey> {
        self.slot_chart_key(ScreenKind::Result)
    }

    #[cfg(any(test, feature = "dev-tools"))]
    #[must_use]
    pub const fn result_chart_writes(&self) -> u64 {
        self.result_chart_writes
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub fn refuse_next_result_chart(&mut self) {
        self.result_chart_refuse = true;
    }

    pub fn invalidate_chart_images(&mut self) {
        self.chart = None;
        if let Some(p) = self.pending.as_mut() {
            p.chart = None;
        }
        self.sync_staged_chart();
        self.sync_chart();
    }

    fn wait_chart(&mut self) -> Result<(), RenderError> {
        #[cfg(test)]
        {
            self.chart_waits += 1;
            if let Some(fault) = self.chart_wait_fault.take() {
                return Err(fault());
            }
        }
        wait_for_gpu(&self.gpu)
    }

    fn valid_chart(&self) -> Option<skin_model::chart_image::ChartTable> {
        let p = self.chart?;
        (self.chart_key() == Some(p.key)).then_some(p.table)
    }

    #[must_use]
    pub fn chart_key(&self) -> Option<skin_model::chart_image::ChartKey> {
        let installed = self.installed.as_ref()?;
        (!self.gpu.lost()).then(|| skin_model::chart_image::ChartKey {
            renderer: self.id,
            installation: installed.loading().id(),
            atlas: installed.bundle().atlas_id().0,
            generation: self.resources,
        })
    }

    #[must_use]
    pub fn bga_key(&self) -> Option<skin_model::bga::BgaKey> {
        if self.gpu.lost() {
            return None;
        }
        self.bga.key(self.id)
    }

    pub fn begin_bga(&mut self, pages: u32) -> Result<skin_model::bga::BgaKey, crate::BgaFault> {
        self.drop_bga();
        self.bga_serial += 1;
        let array =
            crate::bga::BgaArray::new(&self.gpu, &self.bindings.bga, pages, self.bga_serial)?;
        self.note_heavy();
        let key = array.key(self.id).ok_or(crate::BgaFault::Stale)?;
        self.bga = array;
        Ok(key)
    }

    pub fn stage_bga_cells(
        &mut self,
        key: skin_model::bga::BgaKey,
        cells: Vec<(skin_model::bga::CellPlace, Vec<u8>)>,
    ) -> Result<(), crate::BgaFault> {
        self.bga_upload = None;
        if self.bga_key() != Some(key) {
            return Err(crate::BgaFault::Stale);
        }
        self.bga_upload = Some(self.bga.upload(key, cells)?);
        Ok(())
    }

    pub fn upload_boundary(&mut self) -> crate::Uploaded {
        self.upload_boundary_within(crate::UPLOAD_TIME_SLICE, &mut || false, None)
    }

    pub fn bga_boundary(&mut self) -> crate::BgaStep {
        self.upload_boundary().bga
    }

    pub fn bga_boundary_within(&mut self, slice: Duration) -> crate::BgaStep {
        self.upload_boundary_within(slice, &mut || false, None).bga
    }

    pub fn upload_boundary_within(
        &mut self,
        slice: Duration,
        past: &mut dyn crate::UploadGate,
        chart: Option<crate::ChartBands<'_>>,
    ) -> crate::Uploaded {
        self.upload_steps(slice, past, chart, false)
    }

    fn step_staging(&mut self) {
        let _ = self.upload_steps(crate::UPLOAD_TIME_SLICE, &mut || false, None, true);
    }

    fn upload_steps(
        &mut self,
        slice: Duration,
        past: &mut dyn crate::UploadGate,
        mut chart: Option<crate::ChartBands<'_>>,
        staging_only: bool,
    ) -> crate::Uploaded {
        let mut out = crate::Uploaded {
            bga: crate::BgaStep::Idle,
            staged: None,
            text: None,
            chart: None,
            pages: None,
        };
        if !staging_only {
            out.text = self.loading_report.take();
            if self.poll_creations(&mut out) {
                self.finish_pages_creation();
            }
        }
        let clock = self.slice_source();
        let budget = Deadline::after(clock.now(), crate::upload::micros(slice));
        let mut steps = 0_u32;
        loop {
            if let Some(up) = self.bga_upload.as_ref()
                && (self.bga.key(self.id) != Some(up.key)
                    || self.gpu.lost()
                    || !past.current(crate::Payload::Bga))
            {
                self.bga_upload = None;
                out.bga = crate::BgaStep::Done(Err(crate::BgaFault::Stale));
            }
            if let Some(done) = self.stale_loading_text() {
                out.text = Some(done);
            }
            if let Some((lifetime, revision)) = self.loading_text_in_hand()
                && !past.current(crate::Payload::LoadingText { lifetime, revision })
            {
                self.cancel_loading_text();
                out.text = Some(crate::TextDone {
                    lifetime,
                    revision,
                    result: Err(crate::TextFault::Install(LoadingTextError::Stale)),
                });
            }
            if let Some((up, _)) = &chart
                && (self.gpu.lost()
                    || !self.chart_current(up)
                    || !past.current(crate::Payload::Chart))
            {
                out.chart = Some(Err(self.chart_stale()));
                chart = None;
            }
            if !(self.uploading() || chart.is_some()) || (staging_only && !self.staging_steps()) {
                break;
            }
            if self.gpu.device().poll(wgpu::PollType::Poll).is_err() {
                if let Some(request) = self.end_staging_on_loss() {
                    out.staged = Some(crate::StagingEnd::Refused(request));
                }
                if self.bga_upload.take().is_some() {
                    out.bga = crate::BgaStep::Done(Err(crate::BgaFault::Refused));
                }
                if chart.take().is_some() {
                    out.chart = Some(Err(RenderError::DeviceLost));
                }
                break;
            }
            if self.gpu.lost() {
                if let Some(request) = self.end_staging_on_loss() {
                    out.staged = Some(crate::StagingEnd::Refused(request));
                }
                if self.bga_upload.is_some() || chart.is_some() {
                    continue;
                }
                break;
            }
            if !self.step_completed() {
                break;
            }
            self.step = None;
            if let Some(p) = self.pending.as_mut()
                && p.writes
                    .as_ref()
                    .is_some_and(skin_atlas::AtlasWrites::written)
            {
                p.writes = None;
                if p.text_up.is_none() {
                    out.staged = Some(crate::StagingEnd::Ready(p.token));
                }
                continue;
            }
            if !staging_only && let Some(ticket) = self.pages_completed() {
                out.pages = Some(crate::PagesStep::Written(ticket));
                continue;
            }
            if self.staging_steps() {
                if steps > 0 && budget.passed(clock.now()) {
                    break;
                }
                if past.past() {
                    break;
                }
                if self.pending.as_ref().is_some_and(|p| p.writes.is_some()) {
                    let request = self.pending.as_ref().map(|p| p.token.request);
                    let step = self.write_staging_step(budget, past);
                    if self.pending.is_none()
                        && let Some(r) = request
                    {
                        out.staged = Some(crate::StagingEnd::Refused(r));
                    }
                    if step == AtlasStep::Stepped {
                        steps = self.step_done(steps);
                        continue;
                    }
                    break;
                }
                let request = self.pending.as_ref().map(|p| p.token.request);
                match self.staging_text_step(past) {
                    StagingTextStep::Stepped => {
                        steps = self.step_done(steps);
                        continue;
                    }
                    StagingTextStep::Finished => {
                        out.staged = self
                            .pending
                            .as_ref()
                            .map(|p| crate::StagingEnd::Ready(p.token));
                        continue;
                    }
                    StagingTextStep::Failed => {
                        out.staged = request.map(crate::StagingEnd::Refused);
                        continue;
                    }
                    StagingTextStep::Deferred => break,
                    StagingTextStep::Waiting => {}
                }
            }
            if staging_only {
                break;
            }
            if self.loading_upload.is_some() && !self.loading_text_owed() {
                if self
                    .loading_upload
                    .as_ref()
                    .is_some_and(LoadingUpload::written)
                {
                    out.text = self.finish_loading_text(past);
                    continue;
                }
                if steps > 0 && budget.passed(clock.now()) {
                    break;
                }
                if past.past() {
                    break;
                }
                let wrote = match self.write_text_step(past) {
                    Ok(wrote) => wrote,
                    Err(crate::Refused::Past) => break,
                    Err(crate::Refused::Stale) => false,
                };
                if !wrote
                    && !self
                        .loading_upload
                        .as_ref()
                        .is_some_and(LoadingUpload::written)
                {
                    let at = self.loading_text_in_hand();
                    self.cancel_loading_text();
                    out.text = at.map(|(lifetime, revision)| crate::TextDone {
                        lifetime,
                        revision,
                        result: Err(crate::TextFault::Install(LoadingTextError::Stale)),
                    });
                    break;
                }
                steps = self.step_done(steps);
                continue;
            }
            if let Some((up, images)) = chart.as_mut() {
                if up.written() {
                    out.chart = Some(if past.current(crate::Payload::Chart) {
                        self.finish_chart(up)
                    } else {
                        Err(self.chart_stale())
                    });
                    chart = None;
                    continue;
                }
                if steps > 0 && budget.passed(clock.now()) {
                    break;
                }
                if past.past() {
                    break;
                }
                match self.write_chart_band(up, *images, past) {
                    ChartBand::Stepped => {}
                    ChartBand::Deferred => break,
                    ChartBand::Ended(done) => {
                        out.chart = Some(done);
                        break;
                    }
                }
                steps = self.step_done(steps);
                continue;
            }
            if self.result_text_steps() {
                let written = self
                    .result_text_up
                    .as_ref()
                    .and_then(|u| u.upload.as_ref())
                    .is_some_and(text_upload::TextUpload::written);
                if !written {
                    if steps > 0 && budget.passed(clock.now()) {
                        break;
                    }
                    if past.past() {
                        break;
                    }
                }
                match self.result_text_step(past) {
                    ResultTextStep::Stepped => {
                        steps = self.step_done(steps);
                        continue;
                    }
                    ResultTextStep::Again | ResultTextStep::Ended => continue,
                    ResultTextStep::Deferred => break,
                }
            }
            if self
                .bga_upload
                .as_ref()
                .is_some_and(crate::bga::BgaUpload::written)
            {
                self.bga_upload = None;
                out.bga = crate::BgaStep::Done(Ok(()));
                continue;
            }
            if steps > 0 && budget.passed(clock.now()) {
                break;
            }
            if past.past() {
                break;
            }
            let Some(up) = self.bga_upload.as_mut() else {
                if self.write_pages_step(budget, past) == AtlasStep::Stepped {
                    steps = self.step_done(steps);
                    continue;
                }
                if !staging_only && !self.pages_steps() && self.selection_text_steps() {
                    match self.selection_text_step(past) {
                        ResultTextStep::Stepped => {
                            steps = self.step_done(steps);
                            continue;
                        }
                        ResultTextStep::Again | ResultTextStep::Ended => continue,
                        ResultTextStep::Deferred => {}
                    }
                }
                break;
            };
            let (array, gpu) = (&self.bga, &self.gpu);
            #[cfg(test)]
            let (write_fault, submit_fault, submits) = (
                self.step_write_fault,
                self.step_submit_fault,
                &self.step_submits,
            );
            let ((index, staged, gated), refused) = skin_atlas::scoped(gpu.device(), || {
                #[cfg(test)]
                if let Some(f) = write_fault {
                    f(gpu);
                }
                let (staged, gated) = array.write_some(gpu, up, crate::UPLOAD_WRITE, past);
                if staged == 0 {
                    return (None, 0, gated);
                }
                #[cfg(test)]
                {
                    if let Some(f) = submit_fault {
                        f(gpu);
                    }
                    submits.set(submits.get() + 1);
                }
                (Some(gpu.submit([]).1), staged, gated)
            });
            if gated == Some(crate::Refused::Stale) {
                self.bga_upload = None;
                out.bga = crate::BgaStep::Done(Err(crate::BgaFault::Stale));
            }
            let Some(index) = index else {
                break;
            };
            self.step = Some(crate::upload::InFlight::register(
                &self.gpu,
                index,
                staged,
                crate::Payload::Bga,
            ));
            if refused.is_some() {
                self.bga_upload = None;
                out.bga = crate::BgaStep::Done(Err(crate::BgaFault::Refused));
                break;
            }
            steps = self.step_done(steps);
        }
        if matches!(out.bga, crate::BgaStep::Idle) && self.bga_upload.is_some() {
            out.bga = crate::BgaStep::Pending;
        }
        if !staging_only && let Some(r) = self.pages_report.take() {
            out.pages = Some(r);
        }
        out
    }

    #[must_use]
    pub fn waited_upload(&self) -> bool {
        self.staging_steps()
            || self.bga_upload.is_some()
            || self.pages_steps()
            || self.pages_creation.is_some()
            || self.result_text_steps()
    }

    fn uploading(&self) -> bool {
        self.staging_steps()
            || self.loading_upload.is_some()
            || self.bga_upload.is_some()
            || self.pages_steps()
            || self.pages_report.is_some()
            || self.result_text_steps()
            || self.selection_text_steps()
    }

    fn staging_steps(&self) -> bool {
        self.pending.as_ref().is_some_and(Pending::stepping)
    }

    fn write_staging_step(
        &mut self,
        budget: Deadline,
        past: &mut dyn crate::UploadGate,
    ) -> AtlasStep {
        let clock = self.slice_source();
        #[cfg(test)]
        let (write_fault, submit_fault, submits, counts) = (
            self.step_write_fault,
            self.step_submit_fault,
            &self.step_submits,
            &self.step_writes,
        );
        #[cfg(feature = "dev-tools")]
        let refuse = std::mem::take(&mut self.step_refusal);
        let gpu = &self.gpu;
        let Some(p) = self.pending.as_mut() else {
            return AtlasStep::Nothing;
        };
        let request = p.token.request;
        let (PendingRes::Own(r), Some(writes)) = (&p.res, p.writes.as_mut()) else {
            return AtlasStep::Nothing;
        };
        if writes.written() {
            return AtlasStep::Nothing;
        }
        let atlas = &r.atlas;
        #[cfg(feature = "dev-tools")]
        let mut wrote = 0_u64;
        let (submitted, refused) = skin_atlas::scoped(gpu.device(), || {
            #[cfg(test)]
            if let Some(f) = write_fault {
                f(gpu);
            }
            #[cfg(feature = "dev-tools")]
            if refuse {
                crate::upload::refuse(gpu);
            }
            let (n, staged) =
                atlas_writes(gpu, atlas, writes, past, crate::Payload::Staging, || {
                    budget.passed(clock.now())
                });
            if n == 0 {
                return None;
            }
            #[cfg(feature = "dev-tools")]
            {
                wrote = n;
            }
            #[cfg(test)]
            {
                counts.borrow_mut().push(n);
                if let Some(f) = submit_fault {
                    f(gpu);
                }
                submits.set(submits.get() + 1);
            }
            Some((gpu.submit([]), staged))
        });
        let Some(((number, index), staged)) = submitted else {
            return AtlasStep::Nothing;
        };
        atlas.mark(number);
        #[cfg(feature = "dev-tools")]
        {
            let (log, logged) = &mut self.step_log;
            if let Some(slot) = log.get_mut(*logged) {
                *slot = wrote;
            }
            *logged = logged.saturating_add(1);
        }
        self.step = Some(crate::upload::InFlight::register(
            &self.gpu,
            index,
            staged,
            crate::Payload::Staging,
        ));
        if let Some(e) = refused {
            if let Some(p) = self.pending.take() {
                self.retire_candidate(p);
            }
            self.stage_failed = Some((request, RenderError::Atlas(UploadError::Device(e))));
        }
        AtlasStep::Stepped
    }

    fn end_staging_on_loss(&mut self) -> Option<u64> {
        if !self.staging_steps() {
            return None;
        }
        let p = self.pending.take()?;
        let request = p.token.request;
        self.retire_candidate(p);
        self.stage_failed = Some((request, RenderError::DeviceLost));
        Some(request)
    }

    #[must_use]
    pub fn step_in_flight(&self) -> bool {
        self.step.is_some() && !self.step_completed()
    }

    #[must_use]
    pub fn upload_state(&self) -> crate::UploadState {
        if !self.uploading() {
            crate::UploadState::Idle
        } else if self.step_completed() {
            crate::UploadState::Ready
        } else {
            crate::UploadState::InFlight
        }
    }

    pub fn wait_step(&mut self, timeout: Duration) -> Result<bool, RenderError> {
        #[cfg(test)]
        if let Some(seen) = self.step_seen.get() {
            return Ok(seen || self.step.is_none());
        }
        let Some(step) = &self.step else {
            return Ok(true);
        };
        step.wait(
            &self.gpu,
            timeout,
            #[cfg(feature = "dev-tools")]
            self.step_delay,
        )
        .map_err(RenderError::Poll)
    }

    #[cfg(feature = "dev-tools")]
    pub const fn delay_steps(&mut self, delay: Option<Duration>) {
        self.step_delay = delay;
    }

    pub fn set_slice_clock(&mut self, clock: Arc<dyn TimeSource>) {
        self.slice_clock = clock;
    }

    #[cfg(feature = "dev-tools")]
    pub fn override_slice_clock(&mut self, clock: Option<Arc<dyn TimeSource>>) {
        self.slice_override = clock;
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn step_log(&self) -> (&[u64], usize) {
        let (log, logged) = &self.step_log;
        (log.get(..(*logged).min(STEP_LOG)).unwrap_or(&[]), *logged)
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn chart_bands(&self) -> u64 {
        self.chart_bands
    }

    pub(crate) fn slice_source(&self) -> Arc<dyn TimeSource> {
        #[cfg(test)]
        if self.step_cost.get().is_some() {
            return Arc::clone(&self.step_clock) as Arc<dyn TimeSource>;
        }
        #[cfg(feature = "dev-tools")]
        if let Some(clock) = &self.slice_override {
            return Arc::clone(clock);
        }
        Arc::clone(&self.slice_clock)
    }

    fn step_done(&self, steps: u32) -> u32 {
        #[cfg(test)]
        if let Some(each) = self.step_cost.get() {
            self.step_clock.advance(crate::upload::micros(each));
        }
        steps.saturating_add(1)
    }

    fn step_completed(&self) -> bool {
        #[cfg(test)]
        if let Some(seen) = self.step_seen.get() {
            return seen || self.step.is_none();
        }
        self.step.as_ref().is_none_or(|s| {
            s.seen(
                #[cfg(feature = "dev-tools")]
                self.step_delay,
            )
        })
    }

    pub fn cancel_bga_upload(&mut self) {
        self.bga_upload = None;
    }

    #[must_use]
    pub fn bga_upload_bytes(&self) -> u64 {
        self.bga_upload
            .as_ref()
            .map_or(0, crate::bga::BgaUpload::bytes)
    }

    pub fn set_play_movies(&mut self, movies: skin_model::movie::MovieShows) {
        self.skin.set_movies(movies);
    }

    pub fn set_chart_videos(&mut self, videos: skin_model::bga::ChartVideos) {
        if let Some(Pending {
            skin: Some(skin), ..
        }) = &mut self.pending
        {
            skin.set_chart_videos(videos.clone());
        }
        self.skin.set_chart_videos(videos);
    }

    pub fn set_loading_movies(&mut self, movies: skin_model::movie::MovieShows) {
        self.loading_movies = movies;
    }

    pub fn video_reserve(&mut self, slot: u32, width: u32, height: u32) {
        self.video.reserve(&self.gpu, slot, width, height);
    }

    pub fn video_release(&mut self, slot: u32) {
        self.video.release(&self.gpu, slot);
    }

    pub fn retire_movies(&mut self) {
        for slot in 0..crate::video::MAX_MOVIES {
            self.video.release(&self.gpu, slot);
        }
        self.loading_movies = skin_model::movie::MovieShows::default();
        self.skin
            .set_movies(skin_model::movie::MovieShows::default());
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn loading_movies(&self) -> skin_model::movie::MovieShows {
        self.loading_movies
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn video_bytes(&self) -> (u64, u64) {
        self.video.bytes()
    }

    pub fn video_write_with(
        &mut self,
        slot: u32,
        width: u32,
        height: u32,
        fill: impl FnOnce(&mut dyn FnMut(usize, &[u8]) -> bool, [usize; 2]) -> bool,
    ) -> bool {
        self.video.write_with(&self.gpu, slot, width, height, fill)
    }

    pub fn publish_bga(
        &mut self,
        key: Option<skin_model::bga::BgaKey>,
        entries: Vec<skin_model::bga::BgaEntry>,
    ) -> Result<Arc<skin_model::bga::BgaTable>, crate::BgaFault> {
        let table = skin_model::bga::BgaTable::new(entries);
        let table = match key {
            Some(k) if self.bga_key() == Some(k) => table.keyed(k),
            Some(_) => return Err(crate::BgaFault::Stale),
            None => {
                self.drop_bga();
                table
            }
        };
        self.set_bga_table(Arc::new(table));
        Ok(Arc::clone(&self.bga_table))
    }

    #[must_use]
    pub fn published_bga(
        &self,
        key: skin_model::bga::BgaKey,
    ) -> Option<Arc<skin_model::bga::BgaTable>> {
        (self.bga_key() == Some(key) && self.bga_table.key() == Some(key))
            .then(|| Arc::clone(&self.bga_table))
    }

    pub fn drop_bga(&mut self) {
        self.set_bga_table(Arc::new(skin_model::bga::BgaTable::ABSENT));
        let real = self.bga.key(self.id).is_some();
        self.bga = crate::bga::BgaArray::stand_in(&self.gpu, &self.bindings.bga);
        if real {
            self.note_heavy();
        }
    }

    #[must_use]
    pub fn bga_bytes(&self) -> u64 {
        self.bga.key(self.id).map_or(0, |_| self.bga.bytes())
    }

    fn set_bga_table(&mut self, table: Arc<skin_model::bga::BgaTable>) {
        self.bga_table = table;
        self.skin.set_bga_images(Arc::clone(&self.bga_table));
        if let Some(Pending {
            skin: Some(skin), ..
        }) = &mut self.pending
        {
            skin.set_bga_images(Arc::clone(&self.bga_table));
        }
    }

    fn sync_chart(&mut self) {
        let valid = self.valid_chart();
        if valid.is_none() {
            self.chart = None;
        }
        if let Some(installed) = &self.installed {
            installed.loading().set_chart_images(valid);
        }
        self.skin
            .set_chart_images(valid.unwrap_or(skin_model::chart_image::ChartTable::ABSENT));
    }

    #[must_use]
    pub fn installed_pages(&self, kind: ScreenKind) -> Option<&Arc<PackedPages>> {
        (kind == ScreenKind::Result)
            .then_some(self.result_pages.as_ref())
            .flatten()
            .map(|p| &p.pages)
    }

    pub fn disable_result(&mut self) {
        self.cancel_result_text();
        self.result_disabled = true;
        self.remove(ScreenKind::Result);
    }

    pub fn poll_completion(&mut self) -> Result<(), RenderError> {
        if let Some((number, index)) = self.watch.clone() {
            match self.gpu.poll_watch(number, &index) {
                Ok(gpu::Watched::Pending) => return Ok(()),
                Ok(gpu::Watched::Done(_)) => self.watch = None,
                Err(e) => return Err(RenderError::Poll(e)),
            }
        }
        if self.gpu.write_queued() {
            let _ = self.gpu.submit([]);
        }
        let seen = self.gpu.seen();
        self.watch = self.gpu.latest_index().filter(|&(n, _)| n > seen);
        Ok(())
    }

    pub const fn set_destroy_allowed(&mut self, allowed: bool) {
        self.destroy_allowed = allowed;
    }

    #[must_use]
    pub fn filled(&self) -> u32 {
        self.retire.filled_for_cutoff(self.creation_now())
    }

    pub fn destroy_due(&mut self, heavy: bool) -> Destroyed {
        let (out, ran) = self.retire.destroy_due(self.gpu.seen(), heavy);
        if ran {
            self.note_heavy();
        } else if heavy {
            self.release_held();
        }
        out
    }

    #[must_use]
    pub fn due_heavy(&self) -> bool {
        self.retire.due_heavy(self.gpu.seen()) || self.holder.releasable()
    }

    #[must_use]
    pub fn pending_completion(&self) -> bool {
        self.retire.pending_completion(self.gpu.seen())
    }

    pub fn take_handoff(&mut self) -> Option<Handoff> {
        self.retire.take_handoff(self.gpu.seen())
    }

    pub fn return_handoff(&mut self, entry: usize, cpu: CpuParts) -> bool {
        self.retire.return_handoff(entry, cpu).is_ok()
    }

    #[must_use]
    pub const fn result_changes(&self) -> u64 {
        self.retire.result_changes()
    }

    #[must_use]
    pub fn heavy_ops(&self) -> HeavyOps {
        self.heavy.get()
    }

    fn note_heavy(&self) {
        let h = self.heavy.get();
        self.heavy.set(HeavyOps {
            count: h.count + 1,
            last_end: Some(Instant::now()),
        });
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub fn destructions(&self) -> impl Iterator<Item = &DestroyRecord> {
        self.retire.record()
    }

    #[cfg(any(test, feature = "dev-tools"))]
    #[must_use]
    pub const fn destructions_recorded(&self) -> usize {
        self.retire.recorded()
    }

    #[must_use]
    pub const fn release_figures(&self) -> [u64; 3] {
        self.release_figures
    }

    pub fn take_result_release(&mut self) -> bool {
        std::mem::take(&mut self.result_released)
    }

    #[must_use]
    pub const fn result_disabled(&self) -> bool {
        self.result_disabled
    }

    #[must_use]
    pub fn retained_atlases(&self, kind: ScreenKind) -> [Option<AtlasId>; RETAINED_ATLASES] {
        let staged = self
            .pending
            .as_ref()
            .filter(|p| p.token.kind == kind)
            .and_then(|p| match (&p.res, &p.skin) {
                (PendingRes::Own(_), Some(skin)) => Some(skin.bundle().atlas_id()),
                (PendingRes::Pages(Some(r)), _) => Some(r.pages.id()),
                _ => None,
            });
        let mut out = [None; RETAINED_ATLASES];
        let [committed, staging, upload, entries @ ..] = &mut out;
        *committed = self.committed_atlas(kind);
        *staging = staged;
        *upload = (kind == ScreenKind::Result)
            .then(|| self.pages_upload.as_ref().map(|u| u.res.pages.id()))
            .flatten();
        for (o, id) in entries.iter_mut().zip(self.retire.ids(kind)) {
            *o = id;
        }
        out
    }

    #[cfg(any(test, feature = "dev-tools"))]
    #[must_use]
    pub fn entries_holding_pages(&self) -> [bool; RETIREMENT_ENTRIES] {
        self.retire.holding_cpu()
    }

    #[must_use]
    pub fn shared_bytes(&self, id: AtlasId) -> u64 {
        let mut cpu = None;
        let mut gpu = 0u64;
        for (i, c, g) in self.shared_holders().into_iter().flatten() {
            if i == id {
                if c > 0 {
                    cpu.get_or_insert(c);
                }
                gpu = gpu.saturating_add(g);
            }
        }
        cpu.map_or(0, |c| c.saturating_add(gpu))
    }

    fn shared_holders(&self) -> [Option<(AtlasId, u64, u64)>; HOLDERS] {
        let result = Self::screen(ScreenKind::Result)
            .and_then(|i| self.screens.get(i))
            .and_then(Option::as_ref);
        let mut out = [None; HOLDERS];
        let [play, staged, slot, pages, upload, entries @ ..] = &mut out;
        *upload = self.pages_upload.as_ref().map(|u| {
            (
                u.res.pages.id(),
                pages_bytes(&u.res.pages),
                u.res.atlas.bytes(),
            )
        });
        *play = self.installed.as_ref().map(|i| {
            let b = i.bundle();
            (b.atlas_id(), b.shared_bytes(), self.atlas.bytes())
        });
        *staged = self.pending.as_ref().and_then(|p| {
            let gpu = match &p.res {
                PendingRes::Own(r) => r.atlas.bytes(),
                PendingRes::Pages(Some(r)) => r.atlas.bytes(),
                _ => 0,
            };
            match (&p.skin, &p.pages) {
                (Some(s), _) => Some((s.bundle().atlas_id(), s.bundle().shared_bytes(), gpu)),
                (None, Some(pages)) => Some((pages.id(), pages_bytes(pages), gpu)),
                (None, None) => None,
            }
        });
        *slot = result.map(|s| {
            let b = s.installation.bundle();
            (b.atlas_id(), b.shared_bytes(), s.resources.atlas.bytes())
        });
        *pages = self
            .result_pages
            .as_ref()
            .map(|p| (p.pages.id(), pages_bytes(&p.pages), p.atlas.bytes()));
        for (o, (_, f)) in entries.iter_mut().zip(self.retire.filled_entries()) {
            let gpu = f.array.atlas().map_or(0, AtlasTexture::bytes);
            *o = match &f.cpu {
                Some(c) => c.id().map(|id| (id, c.pages_bytes(), gpu)),
                None => f.id.map(|id| (id, 0, gpu)),
            };
        }
        out
    }

    #[must_use]
    pub fn memory(&self) -> MemoryWitness {
        self.memory_with(None, &[])
    }

    #[must_use]
    pub fn memory_with(
        &self,
        selection: Option<&Selection>,
        handed: &[(AtlasId, u64)],
    ) -> MemoryWitness {
        fn entry_loading(f: &Filled) -> Option<&crate::decl::LoadingPresentation> {
            f.cpu.as_ref().and_then(CpuParts::loading)
        }
        let bytes = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        let cache = |c: &TextCache, held: &[&Holder]| {
            held.iter()
                .fold(c.bytes(), |sum, h| sum.saturating_add(bytes(h.bytes())))
        };
        let entries = || self.retire.filled_entries().map(|(_, f)| f);
        let selection_text = Self::screen(ScreenKind::Selection)
            .and_then(|i| self.screens.get(i))
            .and_then(Option::as_ref)
            .map_or(0, |slot| slot.text.bytes());
        let result_slot = Self::screen(ScreenKind::Result)
            .and_then(|i| self.screens.get(i))
            .and_then(Option::as_ref);
        let result_installation = result_slot.map(|s| &s.installation);
        let installed = self.installed.as_ref();
        let pending = self.pending.as_ref();
        let staged = pending.and_then(|p| p.skin.as_ref().map(DeclSkin::installation));
        let (staged_atlas, upload, staged_batch, staged_cache) =
            pending.map_or((0, 0, 0, 0), |p| match &p.res {
                PendingRes::Own(r) => (
                    r.atlas.bytes(),
                    r.atlas.upload_bytes(),
                    r.staging.bytes(),
                    r.text_cache.bytes(),
                ),
                PendingRes::Pages(Some(r)) => (
                    r.atlas.bytes(),
                    r.atlas.upload_bytes(),
                    0,
                    r.text_cache.bytes(),
                ),
                PendingRes::Layout { staging, .. } => (0, 0, staging.bytes(), 0),
                PendingRes::Installed | PendingRes::Pages(None) => (0, 0, 0, 0),
            });
        let staged_atlas = staged_atlas.saturating_add(
            self.staging_creation
                .as_ref()
                .map_or(0, |c| c.t.key.bytes()),
        );
        let committed = [installed, result_installation];
        let staged_cpu = staged.as_ref().filter(|s| {
            !committed
                .into_iter()
                .flatten()
                .any(|i| Arc::ptr_eq(i.bundle(), s.bundle()))
        });
        let staged_loading = staged.as_ref().filter(|s| {
            let held = [installed, result_installation]
                .into_iter()
                .flatten()
                .any(|i| i.loading().same(s.loading()));
            !held
                && !entries()
                    .filter_map(entry_loading)
                    .any(|l| l.same(s.loading()))
        });
        let mut result_loading = result_installation.map_or(0, |i| i.loading().bytes());
        for (k, f) in entries().enumerate() {
            let Some(l) = entry_loading(f).filter(|_| f.kind == ScreenKind::Result) else {
                continue;
            };
            let earlier = entries()
                .take(k)
                .filter(|e| e.kind == ScreenKind::Result)
                .filter_map(entry_loading)
                .any(|e| e.same(l));
            if !earlier && !result_installation.is_some_and(|i| i.loading().same(l)) {
                result_loading = result_loading.saturating_add(l.bytes());
            }
        }
        let mut seen: [Option<AtlasId>; HOLDERS] = [None; HOLDERS];
        let mut marked = 0;
        let mut shared_cpu = 0u64;
        for (id, cpu, _) in self.shared_holders().into_iter().flatten() {
            if cpu == 0 || seen.contains(&Some(id)) {
                continue;
            }
            shared_cpu = shared_cpu.saturating_add(cpu);
            if let Some(s) = seen.get_mut(marked) {
                *s = Some(id);
                marked += 1;
            }
        }
        for (k, &(id, cpu)) in handed.iter().enumerate() {
            let earlier = handed.iter().take(k).any(|&(e, _)| e == id);
            if !earlier && !seen.contains(&Some(id)) {
                shared_cpu = shared_cpu.saturating_add(cpu);
            }
        }
        let held_bundles = [
            installed.map(Installation::bundle),
            staged.as_ref().map(Installation::bundle),
            result_installation.map(Installation::bundle),
        ];
        let default_font = held_bundles
            .into_iter()
            .flatten()
            .chain(entries().filter_map(|f| f.cpu.as_ref().and_then(CpuParts::bundle)))
            .filter_map(|b| b.text_producer())
            .map(|t| t.resident().default_font)
            .max()
            .unwrap_or(0);
        let retired = entries()
            .filter(|f| f.class != Class::RetiredPool)
            .fold(0u64, |sum, f| {
                let cpu = f
                    .cpu
                    .as_ref()
                    .map_or(0, |c| c.own_bytes(f.kind != ScreenKind::Result));
                sum.saturating_add(f.gpu_bytes()).saturating_add(cpu)
            });
        let retired_pool = entries()
            .filter(|f| f.class == Class::RetiredPool)
            .fold(0u64, |sum, f| sum.saturating_add(f.gpu_bytes()));
        let staged_result_text = self.staged_result_text.as_ref().map(|(_, h)| h);
        MemoryWitness {
            default_font,
            text_scratch: self.text_scratch.bytes(),
            text_mask: self.text_scratch.mask_bound(),
            text_upload: self.text_report.upload_bytes,
            text_cache: cache(
                &self.text_cache,
                &[&self.installed_text, &self.installed_loading],
            ),
            staged_text_cache: staged_cache.saturating_add(pending.map_or(0, |p| {
                bytes(p.text.bytes()).saturating_add(bytes(p.loading.bytes()))
            })),
            committed_cpu: installed.map_or(0, |i| i.bundle().resident_bytes()),
            staged_cpu: staged_cpu.map_or(0, |s| s.bundle().resident_bytes()),
            loading: installed.map_or(0, |i| i.loading().bytes()),
            staged_loading: staged_loading.map_or(0, |s| s.loading().bytes()),
            staged_text: self.loading_upload.as_ref().map_or(0, LoadingUpload::bytes),
            atlas: self.atlas.bytes(),
            staged_atlas,
            upload,
            batch: self.staging.bytes(),
            staged_batch,
            attempt: self.skin.attempt_bytes(),
            staged_attempt: pending
                .and_then(|p| p.skin.as_ref())
                .map_or(0, DeclSkin::attempt_bytes),
            selection_text: bytes(selection_text),
            selection_state: selection.map_or(0, Selection::resident_bytes),
            shared_cpu,
            result_cpu: result_installation.map_or(0, |i| i.bundle().resident_bytes()),
            result_batch: result_slot.map_or(0, |s| s.resources.staging.bytes()),
            result_atlas: result_slot.map_or_else(
                || self.result_pages.as_ref().map_or(0, |p| p.atlas.bytes()),
                |s| s.resources.atlas.bytes(),
            ),
            result_text: result_slot
                .map_or(0, |s| cache(&s.resources.text_cache, &[&s.text]))
                .saturating_add(
                    self.result_pages
                        .as_ref()
                        .map_or(0, |p| p.text_cache.bytes()),
                )
                .saturating_add(staged_result_text.map_or(0, |h| bytes(h.bytes()))),
            result_loading,
            pages_upload: self
                .pages_upload
                .as_ref()
                .map_or(0, |u| {
                    let staged = self
                        .step
                        .as_ref()
                        .map_or(0, |s| s.staged_for(crate::Payload::Pages));
                    u.res
                        .atlas
                        .bytes()
                        .saturating_add(staged)
                        .saturating_add(u.res.text_cache.bytes())
                })
                .saturating_add(self.pages_creation.as_ref().map_or(0, |c| c.t.key.bytes())),
            retired,
            retired_pool,
            decision_labels: 0,
            decision_staged: 0,
            decision_text_mask: 0,
            decision_upload: 0,
            held: self.holder.bytes(),
        }
    }

    #[must_use]
    pub fn grant_probe(&self) -> Option<GrantProbe> {
        match &self.output {
            Output::Window(w) => w.waitable.map(GrantProbe::Waitable),
            Output::Offscreen { .. } => None,
        }
    }

    #[must_use]
    pub fn wait_for_frame(&self, timeout_ms: u32) -> bool {
        let waitable = match &self.output {
            Output::Window(w) => w.waitable,
            Output::Offscreen { .. } => None,
        };
        match waitable {
            // SAFETY: the handle belongs to the live swap chain, which is
            // only reconfigured through `&mut self`.
            Some(h) => unsafe {
                WaitForSingleObject(HANDLE(h as *mut _), timeout_ms) == WAIT_OBJECT_0
            },
            None => true,
        }
    }

    /// A plain wait's timeout runs in the system timer's ticks, so a
    /// high-resolution waitable timer is waited on beside the grant.
    pub fn wait_grant_or_pace(&mut self, pace: Duration) -> GrantWait {
        let Some(h) = (match &self.output {
            Output::Window(w) => w.waitable,
            Output::Offscreen { .. } => None,
        }) else {
            return GrantWait::NoWaitable;
        };
        let waitable = HANDLE(h as *mut _);
        if self.pace_timer.is_none() {
            self.pace_timer = PaceTimer::new();
        }
        let us = i64::try_from(pace.as_micros()).unwrap_or(i64::MAX);
        let timer = self
            .pace_timer
            .as_ref()
            .filter(|t| t.set(us).is_ok())
            .map(|t| t.0);
        let woken = match timer {
            // SAFETY: both handles are live: the swap chain's, only
            // reconfigured through `&mut self`, and the timer this renderer
            // owns. The wait's own bound is a guard should the timer fail.
            Some(timer) => unsafe {
                WaitForMultipleObjects(&[waitable, timer], false, pace_bound(pace))
            },
            // SAFETY: as above, the swap chain's live handle.
            None => unsafe { WaitForSingleObject(waitable, pace_bound(pace)) },
        };
        if woken == WAIT_OBJECT_0 {
            GrantWait::Granted
        } else {
            GrantWait::Paced
        }
    }

    #[cfg(feature = "dev-tools")]
    pub fn set_offscreen_frame_wait(&mut self, wait: Option<Duration>) {
        self.offscreen_wait = wait;
    }

    #[cfg(feature = "dev-tools")]
    pub const DEBUG_CLEAR: [u8; 3] = [255, 0, 255];

    #[cfg(feature = "dev-tools")]
    const DEBUG_CLEAR_COLOR: wgpu::Color = wgpu::Color {
        r: 1.0,
        g: 0.0,
        b: 1.0,
        a: 1.0,
    };

    #[cfg(feature = "dev-tools")]
    pub fn set_debug_clear(&mut self) {
        self.clear = Self::DEBUG_CLEAR_COLOR;
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn debug_cleared(&self) -> bool {
        self.clear == Self::DEBUG_CLEAR_COLOR
    }

    #[must_use]
    pub fn has_frame_waitable(&self) -> bool {
        matches!(&self.output, Output::Window(w) if w.waitable.is_some())
    }

    pub fn frame(&mut self, f: &FrameInput<'_>) -> Result<FrameTiming, RenderError> {
        self.build(f).map_err(RenderError::Build)?;
        self.submit()
    }

    pub fn build(&mut self, f: &FrameInput<'_>) -> Result<(), BuildError> {
        self.started = None;
        if let Some(e) = self.refused {
            return Err(e);
        }
        let start = Instant::now();
        let f = FrameInput {
            target: self.target(),
            ..*f
        };
        let live = self.chart_key();
        self.skin.set_chart_live(live);
        self.skin.set_bga_live(self.bga_key());
        if let Err(e) = self.staging.build(self.skin.as_mut(), &f) {
            self.refused = Some(e);
            return Err(e);
        }
        self.started = Some(start);
        Ok(())
    }

    #[must_use]
    pub const fn refused(&self) -> Option<BuildError> {
        self.refused
    }

    pub fn submit(&mut self) -> Result<FrameTiming, RenderError> {
        let Some(start) = self.started.take() else {
            return Ok(FrameTiming {
                cpu: Duration::ZERO,
                sprites: 0,
                dropped: 0,
                outcome: FrameOutcome::NotBuilt,
                present_count: None,
                movies: [false; skin_model::movie::SLOTS],
            });
        };
        let projection = self.staging.projection();
        self.draw(start, None, projection)
    }

    pub fn text_frame(&mut self, lines: &[&str]) -> Result<FrameTiming, RenderError> {
        let start = Instant::now();
        self.staging.fill(|b| text_screen(lines, b));
        self.draw(start, None, Projection::fixed(self.target()))
    }

    pub fn result_frame(
        &mut self,
        lines: &[String],
        graphs: Option<&game::ResultGraphs>,
    ) -> Result<FrameTiming, RenderError> {
        let start = Instant::now();
        self.staging.fill(|b| result_screen(lines, graphs, b));
        self.draw(start, None, Projection::fixed(self.target()))
    }

    #[must_use]
    pub const fn loading_lines(&self, on: LoadingOn) -> bool {
        matches!(on, LoadingOn::Installed) && self.installed.is_none()
    }

    pub fn loading_frame(
        &mut self,
        f: &LoadingFrame<'_>,
        text: Option<&MenuText>,
    ) -> Result<Result<FrameTiming, BuildError>, RenderError> {
        if text.is_some_and(|t| t.owner() != self.id) {
            return Err(RenderError::OtherRenderersText);
        }
        let start = Instant::now();
        self.enter_loading(f.lifetime);
        if let Err(e) = self.build_loading(f) {
            return Ok(Err(e));
        }
        let text = text.filter(|_| self.loading_lines(LoadingOn::Installed));
        let projection = self.staging.projection();
        self.draw(start, text, projection).map(Ok)
    }

    pub fn loading_frame_on(
        &mut self,
        on: LoadingOn,
        f: &LoadingFrame<'_>,
        text: Option<&MenuText>,
    ) -> Result<Result<FrameTiming, BuildError>, RenderError> {
        let LoadingOn::Staged(_) = on else {
            return self.loading_frame(f, text);
        };
        if text.is_some_and(|t| t.owner() != self.id) {
            return Err(RenderError::OtherRenderersText);
        }
        let start = Instant::now();
        if let Err(e) = self.build_loading_on(on, f)? {
            return Ok(Err(e));
        }
        let (projection, draw) = match self.pending.as_ref().map(|p| &p.res) {
            Some(PendingRes::Own(r)) => (r.staging.projection(), Draw::Pending),
            _ => (self.staging.projection(), Draw::Play),
        };
        self.draw_on(start, &[], projection, draw).map(Ok)
    }

    pub fn build_loading_on(
        &mut self,
        on: LoadingOn,
        f: &LoadingFrame<'_>,
    ) -> Result<Result<(), BuildError>, RenderError> {
        let LoadingOn::Staged(token) = on else {
            return Ok(self.build_loading(f));
        };
        let live = self.staged_chart_key(token);
        self.cancel_built();
        if self.loading_refused.is_some_and(|(l, _)| l != f.lifetime) {
            self.loading_refused = None;
        }
        let refused = self.loading_refused(f.lifetime);
        let target = self.target();
        let Some(p) = self
            .pending
            .as_mut()
            .filter(|p| p.token == token && token.kind == ScreenKind::Play)
        else {
            return Err(RenderError::NotStaged);
        };
        let Some(skin) = p.skin.as_mut() else {
            return Err(RenderError::NotStaged);
        };
        let staging = match &mut p.res {
            PendingRes::Own(r) => &mut r.staging,
            PendingRes::Installed => &mut self.staging,
            PendingRes::Layout { .. } | PendingRes::Pages(_) => {
                return Err(RenderError::NotStaged);
            }
        };
        skin.enter_loading(f.lifetime);
        if let Some(e) = refused {
            staging.fill(|_| {});
            return Ok(Err(e));
        }
        let f = LoadingFrame { target, ..*f };
        skin.set_chart_live(live);
        skin.set_movies(self.loading_movies);
        if let Err(e) = staging.build_loading(skin, &f) {
            self.loading_refused = Some((f.lifetime, e));
            return Ok(Err(e));
        }
        Ok(Ok(()))
    }

    fn staged_own(&self, token: PreparedToken) -> bool {
        self.pending.as_ref().is_some_and(|p| {
            p.token == token
                && token.kind == ScreenKind::Play
                && p.skin.is_some()
                && matches!(p.res, PendingRes::Own(_))
        })
    }

    fn staged_chart_key(&self, token: PreparedToken) -> Option<skin_model::chart_image::ChartKey> {
        let p = self.pending.as_ref().filter(|p| p.token == token)?;
        let skin = p.skin.as_ref()?;
        match &p.res {
            PendingRes::Own(r) => (!self.gpu.lost()).then(|| skin_model::chart_image::ChartKey {
                renderer: self.id,
                installation: skin.installation().loading().id(),
                atlas: skin.installation().bundle().atlas_id().0,
                generation: r.id,
            }),
            PendingRes::Installed => self.chart_key(),
            PendingRes::Layout { .. } | PendingRes::Pages(_) => None,
        }
    }

    pub fn enter_loading_on(&mut self, on: LoadingOn, lifetime: u64) {
        let LoadingOn::Staged(token) = on else {
            self.enter_loading(lifetime);
            return;
        };
        if self.loading_refused.is_some_and(|(l, _)| l != lifetime) {
            self.loading_refused = None;
        }
        if let Some(Pending {
            token: t,
            skin: Some(skin),
            ..
        }) = self.pending.as_mut()
            && *t == token
        {
            skin.enter_loading(lifetime);
        }
    }

    pub fn enter_loading(&mut self, lifetime: u64) {
        if self.loading_refused.is_some_and(|(l, _)| l != lifetime) {
            self.loading_refused = None;
        }
        self.skin.enter_loading(lifetime);
    }

    pub fn build_loading(&mut self, f: &LoadingFrame<'_>) -> Result<(), BuildError> {
        self.started = None;
        if let Some(e) = self.loading_refused(f.lifetime) {
            self.staging.fill(|_| {});
            return Err(e);
        }
        let f = LoadingFrame {
            target: self.target(),
            ..*f
        };
        let live = self.chart_key();
        self.skin.set_chart_live(live);
        self.skin.set_movies(self.loading_movies);
        if let Err(e) = self.staging.build_loading(self.skin.as_mut(), &f) {
            self.loading_refused = Some((f.lifetime, e));
            return Err(e);
        }
        Ok(())
    }

    #[must_use]
    pub fn loading_text_key_on(&self, on: LoadingOn) -> Option<LoadingTextKey> {
        let LoadingOn::Staged(token) = on else {
            return self.loading_text_key();
        };
        let p = self.pending.as_ref().filter(|p| p.token == token)?;
        let skin = p.skin.as_ref()?;
        match &p.res {
            PendingRes::Own(r) => Some(LoadingTextKey {
                installation: skin.installation().loading().id(),
                device: self.id,
                resources: r.id,
            }),
            PendingRes::Installed => self.loading_text_key(),
            PendingRes::Layout { .. } | PendingRes::Pages(_) => None,
        }
    }

    #[must_use]
    pub fn loading_text_key(&self) -> Option<LoadingTextKey> {
        let installed = self.installed.as_ref()?;
        Some(LoadingTextKey {
            installation: installed.loading().id(),
            device: self.id,
            resources: self.resources,
        })
    }

    pub fn install_loading_text(
        &mut self,
        key: LoadingTextKey,
        which: TextSlots,
        table: &TextTable,
    ) -> Result<(), LoadingTextError> {
        if self.loading_text_key() != Some(key) {
            return Err(LoadingTextError::Stale);
        }
        let Some(installed) = self.installed.as_ref() else {
            return Err(LoadingTextError::Stale);
        };
        installed
            .loading()
            .install_text(installed.bundle(), which, table)?;
        self.installed_loading
            .release_named(installed.bundle().skin(), which);
        Ok(())
    }

    pub fn prepare_loading_text(
        &mut self,
        lifetime: u64,
        revision: u64,
        which: TextSlots,
        chart: &ChartText<'_>,
    ) {
        self.prepare_loading_text_on(LoadingOn::Installed, lifetime, revision, which, chart);
    }

    pub fn prepare_loading_text_on(
        &mut self,
        on: LoadingOn,
        lifetime: u64,
        revision: u64,
        which: TextSlots,
        chart: &ChartText<'_>,
    ) {
        self.cancel_loading_text();
        let Some(key) = self.loading_text_key_on(on) else {
            return;
        };
        let own = matches!(on, LoadingOn::Staged(token) if self.staged_own(token));
        let target = self.target();
        let bundle = if own {
            let Some(Pending { skin: Some(s), .. }) = self.pending.as_ref() else {
                return;
            };
            Arc::clone(s.installation().bundle())
        } else {
            let Some(installed) = self.installed.as_ref() else {
                return;
            };
            Arc::clone(installed.bundle())
        };
        let skin = bundle.skin();
        #[cfg(feature = "dev-tools")]
        self.count_preparation(key, target, lifetime, revision);
        let mut owed = None;
        let upload = match bundle.text_producer() {
            Some(_) => {
                self.text_report = TextReport::default();
                let mut requests = skin.text_requests(chart, target, &Layout::AUTHOR);
                requests.retain(|r| skin.names_text_slot(which, r.slot));
                if self.staging_text_on(own) {
                    owed = Some((requests, skin.text_slots()));
                    None
                } else {
                    self.place_loading_text(own, &bundle, &requests, skin.text_slots())
                }
            }
            None => None,
        };
        if let Some(up) = &upload {
            self.text_report = up.report().clone();
        }
        let bitmap = skin.loading_bitmap_lines(which, chart);
        self.loading_upload = Some(LoadingUpload {
            on,
            key,
            lifetime,
            revision,
            which,
            upload,
            owed,
            bitmap,
        });
    }

    fn place_loading_text(
        &mut self,
        own: bool,
        bundle: &Arc<SkinBundle>,
        requests: &[skin_model::TextRequest],
        slots: usize,
    ) -> Option<text_upload::TextUpload> {
        let producer = bundle.text_producer()?;
        let scope = bundle.text_scope();
        if own {
            let Some(Pending {
                res: PendingRes::Own(r),
                text,
                loading,
                ..
            }) = self.pending.as_mut()
            else {
                return None;
            };
            return Some(text_upload::TextUpload::begin(
                &mut r.text_cache,
                &mut self.text_scratch,
                producer.as_ref(),
                scope,
                &[&*text, &*loading],
                requests,
                slots,
            ));
        }
        let pending = self
            .pending
            .as_ref()
            .filter(|p| p.token.kind == ScreenKind::Play && matches!(p.res, PendingRes::Installed))
            .map(|p| &p.text);
        let held = [
            Some(&self.installed_text),
            pending,
            Some(&self.installed_loading),
        ];
        let held: Vec<&Holder> = held.into_iter().flatten().collect();
        Some(text_upload::TextUpload::begin(
            &mut self.text_cache,
            &mut self.text_scratch,
            producer.as_ref(),
            scope,
            &held,
            requests,
            slots,
        ))
    }

    pub fn cancel_loading_text(&mut self) {
        self.drop_loading_upload(false);
        self.loading_report = None;
    }

    fn finish_loading_now(&mut self) {
        let installed = self.loading_text_key();
        if self
            .loading_upload
            .as_ref()
            .is_none_or(|t| Some(t.key) != installed)
        {
            return;
        }
        while self.loading_upload.as_ref().is_some_and(|t| !t.written()) {
            if !matches!(self.write_text_step(&mut || false), Ok(true)) {
                break;
            }
        }
        if self.loading_upload.is_none() {
            return;
        }
        #[cfg(test)]
        let waited = self
            .text_hooks
            .wait
            .take()
            .map_or_else(|| wait_for_gpu(&self.gpu), Err);
        #[cfg(not(test))]
        let waited = wait_for_gpu(&self.gpu);
        if let Err(e) = waited {
            let mut t = self.loading_upload.take();
            if let Some(up) = t.as_mut().and_then(|t| t.upload.take()) {
                if up.report().submission.is_some() {
                    self.text_cache.abandon();
                } else {
                    up.abort(&mut self.text_cache);
                }
            }
            self.loading_report = t.map(|t| crate::TextDone {
                lifetime: t.lifetime,
                revision: t.revision,
                result: Err(crate::TextFault::Prepare(e)),
            });
            return;
        }
        if self
            .loading_upload
            .as_ref()
            .is_some_and(LoadingUpload::written)
        {
            self.loading_report = self.finish_loading_text(&mut || false);
        } else {
            self.drop_loading_upload(false);
        }
    }

    fn staging_text_on(&self, own: bool) -> bool {
        self.pending.as_ref().is_some_and(|p| {
            p.text_up.as_ref().is_some_and(|t| t.upload.is_some())
                && matches!(p.res, PendingRes::Own(_)) == own
        })
    }

    fn loading_text_on(&self, own: bool) -> bool {
        let installed = self.loading_text_key();
        self.loading_upload.as_ref().is_some_and(|t| {
            t.upload.is_some() && t.owed.is_none() && (Some(t.key) != installed) == own
        })
    }

    fn loading_text_owed(&self) -> bool {
        let installed = self.loading_text_key();
        self.loading_upload
            .as_ref()
            .is_some_and(|t| t.owed.is_some() && self.staging_text_on(Some(t.key) != installed))
    }

    fn staging_text_step(&mut self, gate: &mut dyn crate::UploadGate) -> StagingTextStep {
        let own = self
            .pending
            .as_ref()
            .is_some_and(|p| matches!(p.res, PendingRes::Own(_)));
        let placed = self
            .pending
            .as_ref()
            .and_then(|p| p.text_up.as_ref())
            .is_some_and(|t| t.upload.is_some());
        if !placed && self.loading_text_on(own) {
            return StagingTextStep::Waiting;
        }
        let Some(p) = self.pending.as_mut() else {
            return StagingTextStep::Waiting;
        };
        let Some(bundle) = p
            .skin
            .as_ref()
            .map(|s| Arc::clone(s.installation().bundle()))
        else {
            return StagingTextStep::Waiting;
        };
        let Some(producer) = bundle.text_producer() else {
            return StagingTextStep::Waiting;
        };
        let Some(st) = p.text_up.as_mut() else {
            return StagingTextStep::Waiting;
        };
        let (atlas, cache, held) = match &mut p.res {
            PendingRes::Own(r) => (&r.atlas, &mut r.text_cache, vec![&p.loading]),
            _ => (
                &self.atlas,
                &mut self.text_cache,
                vec![&self.installed_text, &self.installed_loading],
            ),
        };
        if st.upload.is_none() {
            st.upload = Some(text_upload::TextUpload::begin(
                cache,
                &mut self.text_scratch,
                producer.as_ref(),
                bundle.text_scope(),
                &held,
                &st.requests,
                st.slots,
            ));
        }
        let Some(up) = st.upload.as_mut() else {
            return StagingTextStep::Waiting;
        };
        if !up.written() {
            let before = up.report().upload_bytes;
            let step = up.write_step(
                &self.gpu,
                atlas,
                &mut self.text_scratch,
                producer.as_ref(),
                gate,
                crate::Payload::Staging,
            );
            self.text_report.clone_from(up.report());
            match step {
                Ok(Some(index)) => {
                    let staged = up.report().upload_bytes - before;
                    self.step = Some(crate::upload::InFlight::register(
                        &self.gpu,
                        index,
                        staged,
                        crate::Payload::Staging,
                    ));
                    return StagingTextStep::Stepped;
                }
                Ok(None) => {}
                Err(_) => return StagingTextStep::Deferred,
            }
            if !up.written() {
                return StagingTextStep::Waiting;
            }
        }
        let Some(up) = st.upload.take() else {
            return StagingTextStep::Waiting;
        };
        let finished = up
            .finish(&self.gpu, cache, &held)
            .and_then(|(table, holder, report)| {
                self.text_report = report;
                let Some(skin) = p.skin.as_mut() else {
                    return Ok(holder);
                };
                skin.attach_text(table).map_err(RenderError::Skin)?;
                Ok(holder)
            });
        p.text_up = None;
        match finished {
            Ok(holder) => {
                p.text = holder;
                StagingTextStep::Finished
            }
            Err(e) => {
                let request = p.token.request;
                if let Some(p) = self.pending.take() {
                    self.retire_candidate(p);
                }
                self.stage_failed = Some((request, e));
                StagingTextStep::Failed
            }
        }
    }

    #[must_use]
    pub fn loading_text_in_hand(&self) -> Option<(u64, u64)> {
        self.loading_upload
            .as_ref()
            .map(|t| (t.lifetime, t.revision))
    }

    fn drop_loading_upload(&mut self, own_only: bool) {
        let Some(t) = self.loading_upload.take() else {
            return;
        };
        let installed = self.loading_text_key() == Some(t.key);
        if own_only && installed {
            self.loading_upload = Some(t);
            return;
        }
        self.loading_report = Some(crate::TextDone {
            lifetime: t.lifetime,
            revision: t.revision,
            result: Err(crate::TextFault::Install(LoadingTextError::Stale)),
        });
        #[cfg(feature = "dev-tools")]
        self.count_text(t.lifetime, |c| c.drops += 1);
        let Some(up) = t.upload else {
            return;
        };
        if installed {
            up.abort(&mut self.text_cache);
        } else if self.loading_text_key_on(t.on) == Some(t.key)
            && let Some(Pending {
                res: PendingRes::Own(r),
                ..
            }) = self.pending.as_mut()
        {
            up.abort(&mut r.text_cache);
        }
    }

    fn stale_loading_text(&mut self) -> Option<crate::TextDone> {
        let t = self.loading_upload.as_ref()?;
        let lost = self.gpu.lost();
        if !lost && self.loading_text_key_on(t.on) == Some(t.key) {
            return None;
        }
        let (lifetime, revision) = (t.lifetime, t.revision);
        self.cancel_loading_text();
        Some(crate::TextDone {
            lifetime,
            revision,
            result: Err(if lost {
                crate::TextFault::Prepare(RenderError::DeviceLost)
            } else {
                crate::TextFault::Install(LoadingTextError::Stale)
            }),
        })
    }

    fn write_text_step(
        &mut self,
        gate: &mut dyn crate::UploadGate,
    ) -> Result<bool, crate::Refused> {
        if let Some(t) = self.loading_upload.as_ref()
            && t.owed.is_some()
        {
            let own = Some(t.key) != self.loading_text_key();
            let bundle = if own {
                self.pending
                    .as_ref()
                    .and_then(|p| p.skin.as_ref())
                    .map(|s| Arc::clone(s.installation().bundle()))
            } else {
                self.installed.as_ref().map(|i| Arc::clone(i.bundle()))
            };
            let owed = self.loading_upload.as_mut().and_then(|t| t.owed.take());
            if let (Some(bundle), Some((requests, slots))) = (bundle, owed) {
                let up = self.place_loading_text(own, &bundle, &requests, slots);
                if let Some(t) = self.loading_upload.as_mut() {
                    t.upload = up;
                }
            }
        }
        let installed = self.loading_text_key();
        let Some(t) = self.loading_upload.as_mut() else {
            return Ok(false);
        };
        let payload = crate::Payload::LoadingText {
            lifetime: t.lifetime,
            revision: t.revision,
        };
        let Some(up) = t.upload.as_mut() else {
            return Ok(false);
        };
        let (atlas, bundle) = if Some(t.key) == installed {
            let Some(i) = self.installed.as_ref() else {
                return Ok(false);
            };
            (&self.atlas, Arc::clone(i.bundle()))
        } else {
            let Some(Pending {
                res: PendingRes::Own(r),
                skin: Some(s),
                ..
            }) = self.pending.as_ref()
            else {
                return Ok(false);
            };
            (&r.atlas, Arc::clone(s.installation().bundle()))
        };
        let Some(producer) = bundle.text_producer() else {
            return Ok(false);
        };
        let before = up.report().upload_bytes;
        let step = up.write_step(
            &self.gpu,
            atlas,
            &mut self.text_scratch,
            producer.as_ref(),
            gate,
            payload,
        );
        self.text_report.upload_bytes = up.report().upload_bytes;
        self.text_report
            .submission
            .clone_from(&up.report().submission);
        let Some(index) = step? else {
            return Ok(false);
        };
        let staged = up.report().upload_bytes - before;
        self.step = Some(crate::upload::InFlight::register(
            &self.gpu, index, staged, payload,
        ));
        Ok(true)
    }

    fn finish_loading_text(&mut self, gate: &mut dyn crate::UploadGate) -> Option<crate::TextDone> {
        if let Some((lifetime, revision)) = self.loading_text_in_hand()
            && !gate.current(crate::Payload::LoadingText { lifetime, revision })
        {
            self.cancel_loading_text();
            return Some(crate::TextDone {
                lifetime,
                revision,
                result: Err(crate::TextFault::Install(LoadingTextError::Stale)),
            });
        }
        let t = self.loading_upload.take()?;
        let (lifetime, revision) = (t.lifetime, t.revision);
        let done = |result| {
            Some(crate::TextDone {
                lifetime,
                revision,
                result,
            })
        };
        let installed = self.loading_text_key() == Some(t.key);
        #[cfg(feature = "dev-tools")]
        if t.upload
            .as_ref()
            .is_some_and(|u| u.report().submission.is_some())
            && std::mem::take(&mut self.text_wait_fault)
        {
            if installed {
                self.text_cache.abandon();
            } else if let Some(Pending {
                res: PendingRes::Own(r),
                ..
            }) = self.pending.as_mut()
            {
                r.text_cache.abandon();
            }
            return done(Err(crate::TextFault::Prepare(RenderError::Poll(
                wgpu::PollError::Timeout,
            ))));
        }
        let settled = match t.upload {
            None => Ok((None, Holder::default())),
            Some(up) if installed => {
                let pending = self
                    .pending
                    .as_ref()
                    .filter(|p| {
                        p.token.kind == ScreenKind::Play && matches!(p.res, PendingRes::Installed)
                    })
                    .map(|p| &p.text);
                let held = [
                    Some(&self.installed_text),
                    pending,
                    Some(&self.installed_loading),
                ];
                let held: Vec<&Holder> = held.into_iter().flatten().collect();
                up.finish(&self.gpu, &mut self.text_cache, &held)
                    .map(|(table, holder, report)| (Some(table), holder, report))
                    .map(|(table, holder, report)| {
                        self.text_report = report;
                        (table, holder)
                    })
            }
            Some(up) => {
                if self.loading_text_key_on(t.on) != Some(t.key) {
                    return done(Err(crate::TextFault::Install(LoadingTextError::Stale)));
                }
                let Some(Pending {
                    res: PendingRes::Own(r),
                    text,
                    loading,
                    ..
                }) = self.pending.as_mut()
                else {
                    return done(Err(crate::TextFault::Install(LoadingTextError::Stale)));
                };
                match up.finish(&self.gpu, &mut r.text_cache, &[&*text, &*loading]) {
                    Ok((table, holder, report)) => {
                        self.text_report = report;
                        Ok((Some(table), holder))
                    }
                    Err(e) => Err(e),
                }
            }
        };
        let (table, holder) = match settled {
            Ok(s) => s,
            Err(e) => {
                #[cfg(feature = "dev-tools")]
                self.count_text(lifetime, |c| c.drops += 1);
                return done(Err(crate::TextFault::Prepare(e)));
            }
        };
        let installed = self.install_loading_text_on(
            t.on,
            t.key,
            (lifetime, revision, t.which),
            table.as_ref(),
            t.bitmap,
            holder,
        );
        #[cfg(feature = "dev-tools")]
        self.count_text(lifetime, |c| {
            if installed.is_ok() {
                c.installs += 1;
            } else {
                c.drops += 1;
            }
        });
        done(installed.map_err(crate::TextFault::Install))
    }

    fn install_loading_text_on(
        &mut self,
        on: LoadingOn,
        key: LoadingTextKey,
        (lifetime, revision, which): (u64, u64, TextSlots),
        table: Option<&TextTable>,
        bitmap: BitmapLines,
        holder: Holder,
    ) -> Result<(), LoadingTextError> {
        if self.loading_text_key_on(on) != Some(key) {
            return Err(LoadingTextError::Stale);
        }
        if let LoadingOn::Staged(token) = on
            && self.staged_own(token)
        {
            let Some(Pending {
                skin: Some(skin),
                loading,
                ..
            }) = self.pending.as_mut()
            else {
                return Err(LoadingTextError::Stale);
            };
            let installation = skin.installation();
            installation.loading().install_revision(
                installation.bundle(),
                lifetime,
                revision,
                which,
                table,
                bitmap,
            )?;
            loading.release_named(installation.bundle().skin(), which);
            loading.extend(holder);
            return Ok(());
        }
        let Some(installed) = self.installed.as_ref() else {
            return Err(LoadingTextError::Stale);
        };
        installed.loading().install_revision(
            installed.bundle(),
            lifetime,
            revision,
            which,
            table,
            bitmap,
        )?;
        self.installed_loading
            .release_named(installed.bundle().skin(), which);
        self.installed_loading.extend(holder);
        Ok(())
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn text_count(&self, lifetime: u64) -> crate::TextCount {
        self.text_counts
            .iter()
            .find(|(l, _)| *l == lifetime)
            .map_or_else(crate::TextCount::default, |(_, c)| *c)
    }

    #[cfg(feature = "dev-tools")]
    fn count_text(&mut self, lifetime: u64, f: impl FnOnce(&mut crate::TextCount)) {
        let i = match self.text_counts.iter().position(|(l, _)| *l == lifetime) {
            Some(i) => i,
            None => {
                self.text_counts
                    .push((lifetime, crate::TextCount::default()));
                self.text_counts.len() - 1
            }
        };
        if let Some((_, c)) = self.text_counts.get_mut(i) {
            f(c);
        }
    }

    #[cfg(feature = "dev-tools")]
    fn count_preparation(
        &mut self,
        key: LoadingTextKey,
        target: [u32; 2],
        lifetime: u64,
        revision: u64,
    ) {
        let last = self.text_last.replace((key, target, lifetime, revision));
        self.count_text(lifetime, |c| match last {
            Some((_, _, l, _)) if l != lifetime => c.first += 1,
            None => c.first += 1,
            Some((k, _, _, _)) if k != key => c.key += 1,
            Some((_, t, _, _)) if t != target => c.target += 1,
            Some(_) => c.revision += 1,
        });
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn display_list(&self) -> Option<skin_model::DisplayList> {
        self.skin
            .display_list(self.staging.batch().quads(), self.staging.clips())
    }

    #[cfg(feature = "dev-tools")]
    pub fn fail_next_text_wait(&mut self) {
        self.text_wait_fault = true;
    }

    #[cfg(feature = "dev-tools")]
    pub fn refuse_next_step(&mut self) {
        self.step_refusal = true;
    }

    #[must_use]
    pub fn queue_writes(&self) -> u64 {
        self.gpu.writes()
    }

    pub fn clear_loading_text(&mut self, which: TextSlots) {
        self.clear_loading_text_on(LoadingOn::Installed, which);
    }

    pub fn clear_loading_text_on(&mut self, on: LoadingOn, which: TextSlots) {
        if let LoadingOn::Staged(token) = on
            && self.staged_own(token)
        {
            if let Some(Pending {
                skin: Some(skin),
                loading,
                ..
            }) = self.pending.as_mut()
            {
                let installation = skin.installation();
                installation
                    .loading()
                    .clear_text(installation.bundle(), which);
                loading.release_named(installation.bundle().skin(), which);
            }
            return;
        }
        if let Some(installed) = &self.installed {
            installed.loading().clear_text(installed.bundle(), which);
            self.installed_loading
                .release_named(installed.bundle().skin(), which);
        }
    }

    #[must_use]
    pub fn loading_refused(&self, lifetime: u64) -> Option<BuildError> {
        self.loading_refused
            .filter(|(l, _)| *l == lifetime)
            .map(|(_, e)| e)
    }

    pub fn menu_frame(
        &mut self,
        sprites: impl FnOnce(&mut SpriteBatch),
        text: &MenuText,
    ) -> Result<FrameTiming, RenderError> {
        if text.owner() != self.id {
            return Err(RenderError::OtherRenderersText);
        }
        let start = self.build_menu(sprites);
        self.submit_menu(start, text)
    }

    pub fn build_menu(&mut self, sprites: impl FnOnce(&mut SpriteBatch)) -> Instant {
        let start = Instant::now();
        self.staging.fill(sprites);
        start
    }

    pub fn submit_menu(
        &mut self,
        start: Instant,
        text: &MenuText,
    ) -> Result<FrameTiming, RenderError> {
        if text.owner() != self.id {
            return Err(RenderError::OtherRenderersText);
        }
        self.draw(start, Some(text), Projection::fixed(self.target()))
    }

    #[must_use]
    pub fn selection_bundle(&self) -> Option<&Arc<SkinBundle>> {
        self.committed_installation(ScreenKind::Selection)
            .map(Installation::bundle)
    }

    pub fn prepare_selection_text(&mut self, sel: &mut Selection) -> Result<(), RenderError> {
        self.cancel_selection_text();
        let target = self.target();
        #[cfg(feature = "dev-tools")]
        if std::mem::take(&mut self.selection_faults.1) {
            return Err(RenderError::Skin(SkinError {
                reason: "the selection text was refused (development fault)".to_owned(),
            }));
        }
        let Some(Some(slot)) =
            Self::screen(ScreenKind::Selection).and_then(|i| self.screens.get_mut(i))
        else {
            return Ok(());
        };
        let bundle = Arc::clone(slot.installation.bundle());
        let skin = bundle.skin();
        let requests = skin.selection_text_requests(sel, target, &Layout::AUTHOR);
        #[cfg(feature = "dev-tools")]
        {
            self.selection_requests = requests
                .texts
                .iter()
                .chain(&requests.rows)
                .map(|r| r.text.clone())
                .collect();
        }
        let refused = |e: TextTableError| {
            RenderError::Skin(SkinError {
                reason: e.to_string(),
            })
        };
        if let Some(producer) = bundle.text_producer() {
            self.text_report = TextReport::default();
            let (texts, held, report) = text_upload::prepare(
                text_upload::Prepare {
                    gpu: &self.gpu,
                    atlas: &slot.resources.atlas,
                    cache: &mut slot.resources.text_cache,
                    scratch: &mut self.text_scratch,
                    producer: producer.as_ref(),
                    scope: bundle.text_scope(),
                    held: &[&slot.text],
                    #[cfg(test)]
                    hooks: &mut self.text_hooks,
                    #[cfg(feature = "dev-tools")]
                    wait_fault: &mut self.text_wait_fault,
                },
                &requests.texts,
                skin.text_slots(),
            )?;
            let (rows, row_held, rows_report) = text_upload::prepare(
                text_upload::Prepare {
                    gpu: &self.gpu,
                    atlas: &slot.resources.atlas,
                    cache: &mut slot.resources.text_cache,
                    scratch: &mut self.text_scratch,
                    producer: producer.as_ref(),
                    scope: bundle.text_scope(),
                    held: &[&slot.text, &held],
                    #[cfg(test)]
                    hooks: &mut self.text_hooks,
                    #[cfg(feature = "dev-tools")]
                    wait_fault: &mut self.text_wait_fault,
                },
                &requests.rows,
                skin.song_list_slots(),
            )?;
            #[cfg(feature = "dev-tools")]
            {
                let placed = report
                    .counts
                    .placements
                    .saturating_add(rows_report.counts.placements);
                self.selection_rasterized = usize::try_from(placed).unwrap_or(usize::MAX);
            }
            self.text_report = rows_report;
            let _ = report;
            skin.attach_selection_text(sel, texts, rows)
                .map_err(refused)?;
            slot.text = held;
            slot.text.extend(row_held);
        } else {
            let empty = |n: usize| TextTable::new(vec![None; n]);
            skin.attach_selection_text(
                sel,
                empty(skin.text_slots()),
                empty(skin.song_list_slots()),
            )
            .map_err(refused)?;
            slot.text = Holder::default();
        }
        skin.attach_selection_bitmap_text(sel);
        #[cfg(feature = "dev-tools")]
        {
            self.selection_bitmap_layouts = self.selection_bitmap_layouts.saturating_add(1);
        }
        Ok(())
    }

    pub fn begin_selection_text(&mut self, sel: &mut Selection, bundle: &Arc<SkinBundle>) -> bool {
        self.cancel_selection_text();
        let installed = self
            .selection_bundle()
            .is_some_and(|b| Arc::ptr_eq(b, bundle));
        if !installed {
            return false;
        }
        bundle.skin().attach_selection_bitmap_text(sel);
        #[cfg(feature = "dev-tools")]
        {
            self.selection_bitmap_layouts = self.selection_bitmap_layouts.saturating_add(1);
        }
        let target = self.target();
        let skin = bundle.skin();
        let mut up = SelectionTextUp {
            bundle: Arc::clone(bundle),
            target,
            texts: Vec::new(),
            rows: Vec::new(),
            texts_done: None,
            upload: None,
            done: None,
        };
        if bundle.text_producer().is_some() {
            let requests = skin.selection_text_requests(sel, target, &Layout::AUTHOR);
            up.texts = requests.texts;
            up.rows = requests.rows;
        } else {
            let empty = |n: usize| TextTable::new(vec![None; n]);
            up.done = Some(Ok((
                empty(skin.text_slots()),
                empty(skin.song_list_slots()),
                Holder::default(),
            )));
        }
        self.selection_text_up = Some(up);
        true
    }

    #[must_use]
    pub fn selection_text_ready(&self) -> bool {
        self.selection_text_up
            .as_ref()
            .is_some_and(|u| matches!(u.done, Some(Ok(_))))
    }

    #[must_use]
    pub fn selection_text_lost(&self) -> bool {
        self.selection_text_up
            .as_ref()
            .is_none_or(|u| matches!(u.done, Some(Err(_))))
    }

    pub fn adopt_selection_text(&mut self, sel: &mut Selection) -> bool {
        let target = self.target();
        let ready = self.selection_text_up.as_ref().is_some_and(|u| {
            matches!(u.done, Some(Ok(_)))
                && u.target == target
                && self
                    .selection_bundle()
                    .is_some_and(|b| Arc::ptr_eq(b, &u.bundle))
        });
        if !ready {
            self.cancel_selection_text();
            return false;
        }
        let Some(SelectionTextUp {
            bundle,
            done: Some(Ok((texts, rows, holder))),
            #[cfg(feature = "dev-tools")]
                texts: asked,
            #[cfg(feature = "dev-tools")]
                rows: asked_rows,
            ..
        }) = self.selection_text_up.take()
        else {
            return false;
        };
        #[cfg(feature = "dev-tools")]
        {
            self.selection_requests = asked
                .into_iter()
                .chain(asked_rows)
                .map(|r| r.text)
                .collect();
            self.selection_rasterized = 0;
        }
        let Some(Some(slot)) =
            Self::screen(ScreenKind::Selection).and_then(|i| self.screens.get_mut(i))
        else {
            return false;
        };
        let skin = bundle.skin();
        if skin.attach_selection_text(sel, texts, rows).is_err() {
            return false;
        }
        slot.text = holder;
        true
    }

    pub fn cancel_selection_text(&mut self) {
        let Some(up) = self.selection_text_up.take() else {
            return;
        };
        let Some(u) = up.upload else {
            return;
        };
        if let Some(Some(slot)) =
            Self::screen(ScreenKind::Selection).and_then(|i| self.screens.get_mut(i))
            && Arc::ptr_eq(slot.installation.bundle(), &up.bundle)
        {
            u.abort(&mut slot.resources.text_cache);
        }
    }

    fn selection_text_steps(&self) -> bool {
        self.selection_text_up
            .as_ref()
            .is_some_and(|u| u.done.is_none())
    }

    fn selection_text_step(&mut self, gate: &mut dyn crate::UploadGate) -> ResultTextStep {
        let target = self.target();
        let Some(up) = self.selection_text_up.as_mut().filter(|u| u.done.is_none()) else {
            return ResultTextStep::Ended;
        };
        let bundle = Arc::clone(&up.bundle);
        let slot = Self::screen(ScreenKind::Selection)
            .and_then(|i| self.screens.get_mut(i))
            .and_then(Option::as_mut)
            .filter(|s| Arc::ptr_eq(s.installation.bundle(), &bundle));
        let (
            Some(producer),
            Some(Slot {
                resources, text, ..
            }),
        ) = (bundle.text_producer(), slot)
        else {
            up.upload = None;
            up.texts_done = None;
            up.done = Some(Err(RenderError::ChartChanged));
            return ResultTextStep::Ended;
        };
        if up.target != target {
            if let Some(u) = up.upload.take() {
                u.abort(&mut resources.text_cache);
            }
            up.texts_done = None;
            up.done = Some(Err(RenderError::ChartChanged));
            return ResultTextStep::Ended;
        }
        let skin = bundle.skin();
        let held: Vec<&Holder> = match &up.texts_done {
            Some((_, h)) => vec![&*text, h],
            None => vec![&*text],
        };
        if up.upload.is_none() {
            let (requests, slots) = if up.texts_done.is_some() {
                (&up.rows, skin.song_list_slots())
            } else {
                (&up.texts, skin.text_slots())
            };
            up.upload = Some(text_upload::TextUpload::begin(
                &mut resources.text_cache,
                &mut self.text_scratch,
                producer.as_ref(),
                bundle.text_scope(),
                &held,
                requests,
                slots,
            ));
        }
        let Some(u) = up.upload.as_mut() else {
            return ResultTextStep::Ended;
        };
        if !u.written() {
            let before = u.report().upload_bytes;
            let step = u.write_step(
                &self.gpu,
                &resources.atlas,
                &mut self.text_scratch,
                producer.as_ref(),
                gate,
                crate::Payload::Staging,
            );
            return match step {
                Ok(Some(index)) => {
                    let staged = u.report().upload_bytes - before;
                    self.step = Some(crate::upload::InFlight::register(
                        &self.gpu,
                        index,
                        staged,
                        crate::Payload::Staging,
                    ));
                    ResultTextStep::Stepped
                }
                Ok(None) => ResultTextStep::Again,
                Err(_) => ResultTextStep::Deferred,
            };
        }
        let Some(u) = up.upload.take() else {
            return ResultTextStep::Ended;
        };
        let finished = u.finish(&self.gpu, &mut resources.text_cache, &held);
        drop(held);
        match finished {
            Err(e) => {
                up.texts_done = None;
                up.done = Some(Err(e));
                ResultTextStep::Ended
            }
            Ok((table, holder, _)) => match up.texts_done.take() {
                None => {
                    up.texts_done = Some((table, holder));
                    ResultTextStep::Again
                }
                Some((texts, mut lines)) => {
                    lines.extend(holder);
                    up.done = Some(Ok((texts, table, lines)));
                    #[cfg(feature = "dev-tools")]
                    {
                        self.selection_prefetched = self.selection_prefetched.saturating_add(1);
                    }
                    ResultTextStep::Ended
                }
            },
        }
    }

    pub fn build_selection(
        &mut self,
        sel: &mut Selection,
        f: &SelectionFrame<'_>,
        strip: &[Sprite],
    ) -> Result<(), BuildError> {
        self.started = None;
        let start = Instant::now();
        #[cfg(feature = "dev-tools")]
        BUILD_START.with(|b| b.set(Some(start)));
        let target = self.target();
        #[cfg(feature = "dev-tools")]
        if std::mem::take(&mut self.selection_faults.0) {
            return Err(BuildError::Kind);
        }
        sel.set_chart_live(self.pool_chart_key());
        let Some(Some(slot)) =
            Self::screen(ScreenKind::Selection).and_then(|i| self.screens.get_mut(i))
        else {
            return Err(BuildError::Kind);
        };
        let f = SelectionFrame { target, ..*f };
        let (placed, n) =
            placed_strip::<STRIP_SPRITES>(strip, &slot.resources.staging.projection(), target);
        let bundle = slot.installation.bundle();
        let uvs = bundle.uvs();
        let skin = bundle.skin();
        slot.resources.staging.build_with(
            |quads| skin.build_selection(sel, &f, uvs, quads),
            placed.get(..n).unwrap_or_default(),
        )?;
        self.started = Some(start);
        Ok(())
    }

    pub fn submit_selection(&mut self, texts: &[&MenuText]) -> Result<FrameTiming, RenderError> {
        self.submit_screen(ScreenKind::Selection, texts)
    }

    fn submit_screen(
        &mut self,
        kind: ScreenKind,
        texts: &[&MenuText],
    ) -> Result<FrameTiming, RenderError> {
        if texts.iter().any(|t| t.owner() != self.id) {
            return Err(RenderError::OtherRenderersText);
        }
        let screen = Self::screen(kind);
        let none = FrameTiming {
            cpu: Duration::ZERO,
            sprites: 0,
            dropped: 0,
            outcome: FrameOutcome::NotBuilt,
            present_count: None,
            movies: [false; skin_model::movie::SLOTS],
        };
        let Some(start) = self.started.take() else {
            return Ok(none);
        };
        let Some(Some(slot)) = screen.and_then(|i| self.screens.get(i)) else {
            return Ok(none);
        };
        let projection = slot.resources.staging.projection();
        self.draw_on(
            start,
            texts,
            projection,
            screen.map_or(Draw::Play, Draw::Slot),
        )
    }

    #[cfg(feature = "dev-tools")]
    pub fn refuse_next_selection(&mut self, text: bool) {
        if text {
            self.selection_faults.1 = true;
        } else {
            self.selection_faults.0 = true;
        }
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn selection_quads(&self) -> Option<Vec<skin_model::Quad>> {
        let i = Self::screen(ScreenKind::Selection)?;
        let slot = self.screens.get(i)?.as_ref()?;
        Some(slot.resources.staging.batch().quads().quads().to_vec())
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn selection_observations(&self) -> Option<Vec<skin_model::ElementObservation>> {
        let i = Self::screen(ScreenKind::Selection)?;
        let slot = self.screens.get(i)?.as_ref()?;
        Some(
            slot.resources
                .staging
                .batch()
                .quads()
                .observations()
                .to_vec(),
        )
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn selection_requests(&self) -> (&[String], usize) {
        (&self.selection_requests, self.selection_rasterized)
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn selection_prefetched(&self) -> u64 {
        self.selection_prefetched
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn selection_bitmap_layouts(&self) -> u64 {
        self.selection_bitmap_layouts
    }

    #[must_use]
    pub fn result_bundle(&self) -> Option<&Arc<SkinBundle>> {
        self.committed_installation(ScreenKind::Result)
            .map(Installation::bundle)
    }

    pub fn prepare_result_text(&mut self, res: &mut ResultScreen) -> Result<(), RenderError> {
        #[cfg(any(test, feature = "dev-tools"))]
        if std::mem::take(&mut self.result_faults.1) {
            return Err(RenderError::Skin(SkinError {
                reason: "the result text was refused (development fault)".to_owned(),
            }));
        }
        let target = self.target();
        let pending = self
            .pending
            .as_mut()
            .filter(|p| p.token.kind == ScreenKind::Result);
        let staged = pending
            .as_ref()
            .and_then(|p| p.skin.as_ref())
            .map(|s| Arc::clone(s.bundle()));
        let slot = Self::screen(ScreenKind::Result)
            .and_then(|i| self.screens.get_mut(i))
            .and_then(Option::as_mut);
        let Some(bundle) =
            staged.or_else(|| slot.as_ref().map(|s| Arc::clone(s.installation.bundle())))
        else {
            return Ok(());
        };
        let (atlas, cache, held) = match (
            pending.map(|p| &mut p.res),
            slot,
            self.result_pages.as_mut(),
        ) {
            (Some(PendingRes::Own(r)), _, _) => (&r.atlas, &mut r.text_cache, None),
            (_, Some(s), _) => {
                let Slot {
                    resources, text, ..
                } = s;
                (&resources.atlas, &mut resources.text_cache, Some(&*text))
            }
            (_, None, Some(p)) => (&p.atlas, &mut p.text_cache, None),
            _ => return Ok(()),
        };
        let skin = bundle.skin();
        let refused = |e: TextTableError| {
            RenderError::Skin(SkinError {
                reason: e.to_string(),
            })
        };
        let holder = match bundle.text_producer() {
            Some(producer) => {
                self.text_report = TextReport::default();
                let requests = skin.result_text_requests(res, target, &Layout::AUTHOR);
                let (table, holder, report) = text_upload::prepare(
                    text_upload::Prepare {
                        gpu: &self.gpu,
                        atlas,
                        cache,
                        scratch: &mut self.text_scratch,
                        producer: producer.as_ref(),
                        scope: bundle.text_scope(),
                        held: held.as_slice(),
                        #[cfg(test)]
                        hooks: &mut self.text_hooks,
                        #[cfg(feature = "dev-tools")]
                        wait_fault: &mut self.text_wait_fault,
                    },
                    &requests,
                    skin.text_slots(),
                )?;
                self.text_report = report;
                skin.attach_result_text(res, table).map_err(refused)?;
                holder
            }
            None => {
                skin.attach_result_text(res, TextTable::new(vec![None; skin.text_slots()]))
                    .map_err(refused)?;
                Holder::default()
            }
        };
        skin.attach_result_bitmap_text(res);
        self.staged_result_text = Some((bundle.atlas_id(), holder));
        Ok(())
    }

    pub fn begin_result_text(&mut self, res: &ResultScreen) -> Result<(), RenderError> {
        #[cfg(any(test, feature = "dev-tools"))]
        if std::mem::take(&mut self.result_faults.1) {
            return Err(RenderError::Skin(SkinError {
                reason: "the result text was refused (development fault)".to_owned(),
            }));
        }
        self.cancel_result_text();
        let target = self.target();
        let pending = self
            .pending
            .as_ref()
            .filter(|p| p.token.kind == ScreenKind::Result);
        let staged = pending
            .and_then(|p| p.skin.as_ref())
            .map(|s| Arc::clone(s.bundle()));
        let own = pending
            .filter(|p| matches!(p.res, PendingRes::Own(_)))
            .map(|p| p.token);
        let slot = Self::screen(ScreenKind::Result)
            .and_then(|i| self.screens.get(i))
            .and_then(Option::as_ref);
        let bundle = staged.or_else(|| slot.map(|s| Arc::clone(s.installation.bundle())));
        let placed = own.is_some() || slot.is_some() || self.result_pages.is_some();
        let mut up = ResultTextUp {
            bundle: bundle.filter(|_| placed),
            own,
            requests: Vec::new(),
            slots: 0,
            upload: None,
            done: None,
        };
        match up.bundle.as_ref() {
            None => up.done = Some(Ok(None)),
            Some(b) => {
                let skin = b.skin();
                up.slots = skin.text_slots();
                if b.text_producer().is_some() {
                    self.text_report = TextReport::default();
                    up.requests = skin.result_text_requests(res, target, &Layout::AUTHOR);
                } else {
                    up.done = Some(Ok(Some((
                        TextTable::new(vec![None; up.slots]),
                        Holder::default(),
                    ))));
                }
            }
        }
        self.result_text_up = Some(up);
        Ok(())
    }

    pub fn result_text_answer(
        &mut self,
        res: &mut ResultScreen,
    ) -> Option<Result<(), RenderError>> {
        self.result_text_up.as_ref()?.done.as_ref()?;
        let up = self.result_text_up.take()?;
        let (table, holder) = match up.done? {
            Err(e) => return Some(Err(e)),
            Ok(None) => return Some(Ok(())),
            Ok(Some(done)) => done,
        };
        let bundle = up.bundle?;
        let skin = bundle.skin();
        if let Err(e) = skin.attach_result_text(res, table) {
            return Some(Err(RenderError::Skin(SkinError {
                reason: e.to_string(),
            })));
        }
        skin.attach_result_bitmap_text(res);
        self.staged_result_text = Some((bundle.atlas_id(), holder));
        Some(Ok(()))
    }

    pub fn cancel_result_text(&mut self) {
        let Some(up) = self.result_text_up.take() else {
            return;
        };
        let Some(u) = up.upload else {
            return;
        };
        match up.own {
            Some(token) => {
                if let Some(PendingRes::Own(r)) = self
                    .pending
                    .as_mut()
                    .filter(|p| p.token == token)
                    .map(|p| &mut p.res)
                {
                    u.abort(&mut r.text_cache);
                }
            }
            None => {
                let slot = Self::screen(ScreenKind::Result)
                    .and_then(|i| self.screens.get_mut(i))
                    .and_then(Option::as_mut);
                match (slot, self.result_pages.as_mut()) {
                    (Some(s), _) => u.abort(&mut s.resources.text_cache),
                    (None, Some(p)) => u.abort(&mut p.text_cache),
                    (None, None) => {}
                }
            }
        }
    }

    fn result_text_steps(&self) -> bool {
        self.result_text_up
            .as_ref()
            .is_some_and(|u| u.done.is_none())
    }

    fn result_text_step(&mut self, gate: &mut dyn crate::UploadGate) -> ResultTextStep {
        let Some(up) = self.result_text_up.as_mut().filter(|u| u.done.is_none()) else {
            return ResultTextStep::Ended;
        };
        let Some(bundle) = up.bundle.clone() else {
            up.done = Some(Ok(None));
            return ResultTextStep::Ended;
        };
        let Some(producer) = bundle.text_producer() else {
            up.done = Some(Ok(None));
            return ResultTextStep::Ended;
        };
        let slot = Self::screen(ScreenKind::Result)
            .and_then(|i| self.screens.get_mut(i))
            .and_then(Option::as_mut);
        let dest = match up.own {
            Some(token) => match self
                .pending
                .as_mut()
                .filter(|p| p.token == token)
                .map(|p| &mut p.res)
            {
                Some(PendingRes::Own(r)) => Some((&r.atlas, &mut r.text_cache, None)),
                _ => None,
            },
            None => match (slot, self.result_pages.as_mut()) {
                (Some(s), _) => {
                    let Slot {
                        resources, text, ..
                    } = s;
                    Some((&resources.atlas, &mut resources.text_cache, Some(&*text)))
                }
                (None, Some(p)) => Some((&p.atlas, &mut p.text_cache, None)),
                (None, None) => None,
            },
        };
        let Some((atlas, cache, held)) = dest else {
            up.upload = None;
            up.done = Some(Err(RenderError::ChartChanged));
            return ResultTextStep::Ended;
        };
        let held: Vec<&Holder> = held.into_iter().collect();
        if up.upload.is_none() {
            up.upload = Some(text_upload::TextUpload::begin(
                cache,
                &mut self.text_scratch,
                producer.as_ref(),
                bundle.text_scope(),
                &held,
                &up.requests,
                up.slots,
            ));
        }
        let Some(u) = up.upload.as_mut() else {
            return ResultTextStep::Ended;
        };
        if !u.written() {
            let before = u.report().upload_bytes;
            let step = u.write_step(
                &self.gpu,
                atlas,
                &mut self.text_scratch,
                producer.as_ref(),
                gate,
                crate::Payload::Staging,
            );
            self.text_report.clone_from(u.report());
            return match step {
                Ok(Some(index)) => {
                    let staged = u.report().upload_bytes - before;
                    self.step = Some(crate::upload::InFlight::register(
                        &self.gpu,
                        index,
                        staged,
                        crate::Payload::Staging,
                    ));
                    ResultTextStep::Stepped
                }
                Ok(None) => ResultTextStep::Again,
                Err(_) => ResultTextStep::Deferred,
            };
        }
        let Some(u) = up.upload.take() else {
            return ResultTextStep::Ended;
        };
        up.done = Some(match u.finish(&self.gpu, cache, &held) {
            Ok((table, holder, report)) => {
                self.text_report = report;
                Ok(Some((table, holder)))
            }
            Err(e) => Err(e),
        });
        ResultTextStep::Ended
    }

    pub fn install_staged_result_text(&mut self) -> bool {
        let Some((id, holder)) = self.staged_result_text.take() else {
            return false;
        };
        match Self::screen(ScreenKind::Result)
            .and_then(|i| self.screens.get_mut(i))
            .and_then(Option::as_mut)
        {
            Some(slot) if slot.installation.bundle().atlas_id() == id => {
                slot.text = holder;
                true
            }
            _ => false,
        }
    }

    pub fn build_result(
        &mut self,
        res: &mut ResultScreen,
        f: &ResultFrame<'_>,
        strip: &[Sprite],
    ) -> Result<(), BuildError> {
        self.started = None;
        let start = Instant::now();
        #[cfg(feature = "dev-tools")]
        BUILD_START.with(|b| b.set(Some(start)));
        let target = self.target();
        #[cfg(any(test, feature = "dev-tools"))]
        if std::mem::take(&mut self.result_faults.0) {
            return Err(BuildError::Kind);
        }
        let Some(Some(slot)) =
            Self::screen(ScreenKind::Result).and_then(|i| self.screens.get_mut(i))
        else {
            return Err(BuildError::Kind);
        };
        let f = ResultFrame { target, ..*f };
        let (placed, n) = placed_strip::<RESULT_STRIP_SPRITES>(
            strip,
            &slot.resources.staging.projection(),
            target,
        );
        let bundle = slot.installation.bundle();
        let uvs = bundle.uvs();
        let skin = bundle.skin();
        res.set_chart_live(
            (!self.gpu.lost()).then(|| skin_model::chart_image::ChartKey {
                renderer: self.id,
                installation: slot.installation.loading().id(),
                atlas: bundle.atlas_id().0,
                generation: slot.resources.atlas.serial(),
            }),
        );
        slot.resources.staging.build_with(
            |quads| skin.build_result(res, &f, uvs, quads),
            placed.get(..n).unwrap_or_default(),
        )?;
        self.started = Some(start);
        Ok(())
    }

    pub fn submit_result(&mut self, texts: &[&MenuText]) -> Result<FrameTiming, RenderError> {
        self.submit_screen(ScreenKind::Result, texts)
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub fn refuse_next_result(&mut self, text: bool) {
        if text {
            self.result_faults.1 = true;
        } else {
            self.result_faults.0 = true;
        }
    }

    #[must_use]
    pub fn decision_bundle(&self) -> Option<&Arc<SkinBundle>> {
        self.committed_installation(ScreenKind::Decision)
            .map(Installation::bundle)
    }

    pub fn decision_rows(&self) -> Option<Result<RowPlan, RenderError>> {
        let slot = self.decision_slot()?;
        let skin = slot.installation.bundle().skin();
        let rows = skin.outline_rows(self.target(), &Layout::AUTHOR);
        let side = slot
            .resources
            .labels
            .map_or(0, |_| slot.resources.atlas.side());
        Some(RowPlan::new(&rows, side, skin.text_slots(), self.target()))
    }

    fn decision_slot(&self) -> Option<&Slot> {
        Self::screen(ScreenKind::Decision)
            .and_then(|i| self.screens.get(i))
            .and_then(Option::as_ref)
    }

    fn label_target(&self) -> Option<LabelTarget<'_>> {
        let slot = self.decision_slot()?;
        Some(LabelTarget {
            gpu: &self.gpu,
            atlas: &slot.resources.atlas,
            region: slot.resources.labels,
            #[cfg(test)]
            after_submit: self.decision_after_submit,
            #[cfg(test)]
            in_scope: self.decision_in_scope,
            #[cfg(test)]
            scope_pairs: &self.decision_scope_pairs,
        })
    }

    pub fn write_decision_labels(&mut self, store: &mut LabelStore) -> FillStep {
        match self.label_target() {
            Some(t) => decision_labels::write_rows(&t, store),
            None => FillStep::Idle,
        }
    }

    pub fn settle_decision_labels(
        &mut self,
        store: &mut LabelStore,
    ) -> Result<Settled, RenderError> {
        #[cfg(any(test, feature = "dev-tools"))]
        if std::mem::take(&mut self.decision_settle_fault) {
            return Err(RenderError::Poll(wgpu::PollError::Timeout));
        }
        match self.label_target() {
            Some(t) => decision_labels::settle(&t, store),
            None => Ok(Settled::Pending),
        }
    }

    pub fn restore_decision_labels(
        &mut self,
        store: &mut LabelStore,
        slot: usize,
        staged: decision_labels::StagedLabels,
    ) -> Result<bool, RenderError> {
        match self.label_target() {
            Some(t) => decision_labels::restore_pinned(&t, store, slot, staged),
            None => Err(RenderError::LabelRegion { needed: 0, band: 0 }),
        }
    }

    #[must_use]
    pub fn device_lost(&self) -> bool {
        self.gpu.lost()
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub fn fail_next_decision_settle(&mut self) {
        self.decision_settle_fault = true;
    }

    #[must_use]
    pub fn watch_completion(&self) -> Arc<std::sync::atomic::AtomicBool> {
        decision_labels::watch(&self.gpu)
    }

    pub fn build_decision(
        &mut self,
        dec: &mut DecisionScreen,
        labels: DecisionLabels<'_>,
        f: &DecisionFrame<'_>,
    ) -> Result<(), BuildError> {
        self.started = None;
        let start = Instant::now();
        let target = self.target();
        #[cfg(any(test, feature = "dev-tools"))]
        if std::mem::take(&mut self.decision_fault) {
            return Err(BuildError::Kind);
        }
        let Some(Some(slot)) =
            Self::screen(ScreenKind::Decision).and_then(|i| self.screens.get_mut(i))
        else {
            return Err(BuildError::Kind);
        };
        let f = DecisionFrame { target, ..*f };
        let bundle = slot.installation.bundle();
        let uvs = bundle.uvs();
        let skin = bundle.skin();
        #[cfg(feature = "dev-tools")]
        let alloc = self.decision_alloc.take();
        slot.resources.staging.build_with(
            |quads| {
                #[cfg(feature = "dev-tools")]
                if let Some(refuse) = alloc {
                    drop(std::hint::black_box(Box::new(0_u8)));
                    if refuse {
                        return Err(BuildError::Kind);
                    }
                }
                skin.build_decision_with(dec, labels, &f, uvs, quads)
            },
            &[],
        )?;
        self.started = Some(start);
        Ok(())
    }

    pub fn submit_decision(&mut self, texts: &[&MenuText]) -> Result<FrameTiming, RenderError> {
        self.submit_screen(ScreenKind::Decision, texts)
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub fn refuse_next_decision(&mut self) {
        self.decision_fault = true;
    }

    #[cfg(feature = "dev-tools")]
    pub fn allocate_in_next_decision(&mut self, refuse: bool) {
        self.decision_alloc = Some(refuse);
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn result_quads(&self) -> Option<Vec<skin_model::Quad>> {
        let i = Self::screen(ScreenKind::Result)?;
        let slot = self.screens.get(i)?.as_ref()?;
        Some(slot.resources.staging.batch().quads().quads().to_vec())
    }

    #[cfg(test)]
    pub(crate) fn text_cache_state(&self, kind: ScreenKind) -> Option<(usize, i64)> {
        Self::screen(kind)
            .and_then(|i| self.screens.get(i))
            .and_then(Option::as_ref)
            .map(|s| {
                (
                    s.resources.text_cache.unpublished(),
                    s.resources.text_cache.free(),
                )
            })
    }

    #[cfg(test)]
    pub(crate) fn staged_text_cache_state(&self) -> Option<(usize, i64)> {
        match self.pending.as_ref().map(|p| &p.res) {
            Some(PendingRes::Own(r)) => Some((r.text_cache.unpublished(), r.text_cache.free())),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn result_text_cache_bytes(&self) -> u64 {
        Self::screen(ScreenKind::Result)
            .and_then(|i| self.screens.get(i))
            .and_then(Option::as_ref)
            .map_or(0, |s| s.resources.text_cache.bytes())
    }

    #[cfg(test)]
    pub(crate) fn fail_staged_buffers(&mut self, on: bool) {
        self.buffer_fault = on;
    }

    #[cfg(any(test, feature = "dev-tools"))]
    #[must_use]
    pub const fn atlas_uploads(&self) -> u64 {
        self.atlas_uploads
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub const fn take_upload_timing(&mut self) -> Option<UploadTiming> {
        self.upload_timing.take()
    }

    fn draw(
        &mut self,
        start: Instant,
        text: Option<&MenuText>,
        projection: Projection,
    ) -> Result<FrameTiming, RenderError> {
        self.draw_on(start, text.as_slice(), projection, Draw::Play)
    }

    fn draw_on(
        &mut self,
        start: Instant,
        texts: &[&MenuText],
        projection: Projection,
        on: Draw,
    ) -> Result<FrameTiming, RenderError> {
        self.started = None;
        #[cfg(feature = "dev-tools")]
        let p_own = crate::probe::own_time();
        let play = (&self.staging, &self.instances, &self.atlas_bind);
        let (staging, instances, atlas_bind) = match on {
            Draw::Play => play,
            Draw::Slot(i) => match self.screens.get(i).and_then(Option::as_ref) {
                Some(slot) => (
                    &slot.resources.staging,
                    &slot.resources.instances,
                    &slot.resources.atlas_bind,
                ),
                None => play,
            },
            Draw::Pending => match &self.pending {
                Some(Pending {
                    res: PendingRes::Own(r),
                    ..
                }) => (&r.staging, &r.instances, &r.atlas_bind),
                _ => play,
            },
        };
        #[cfg(feature = "dev-tools")]
        let p_first = crate::probe::on()
            .then(|| {
                let key = crate::probe::array_key(self.drawn_atlas(on).texture());
                crate::probe::first_use(key).map(|caller| (key, caller))
            })
            .flatten();
        #[cfg(feature = "dev-tools")]
        let mut p_drew = false;
        let sprites = staging.instances().len();
        let staged = u32::try_from(sprites).unwrap_or(u32::MAX);
        let timing = |cpu, outcome| FrameTiming {
            cpu,
            sprites,
            dropped: staging.batch().dropped(),
            outcome,
            present_count: None,
            movies: staging.batch().movies(),
        };
        if let Some(e) = self.surface_refused.take() {
            return Err(e);
        }
        if self.minimized {
            let cpu = start.elapsed();
            #[cfg(feature = "dev-tools")]
            let cpu = cpu.saturating_sub(crate::probe::own_time().saturating_sub(p_own));
            return Ok(timing(cpu, FrameOutcome::Invisible));
        }
        let acquire = Instant::now();
        #[cfg(feature = "dev-tools")]
        let p_acquire = crate::probe::Span::at(acquire);
        let (frame, view) = match &mut self.output {
            Output::Window(w) => match acquisition(w.surface.get_current_texture()) {
                Acquisition::Image(t) => {
                    let view = t
                        .texture
                        .create_view(&wgpu::TextureViewDescriptor::default());
                    (Some(t), view)
                }
                Acquisition::Skip {
                    outcome,
                    reconfigure,
                } => {
                    #[cfg(feature = "dev-tools")]
                    if crate::probe::frame_armed() {
                        crate::probe::arm_frame(false);
                        crate::probe::mark("rf:output", 0);
                        crate::probe::mark("rf:wait_us", crate::probe::us(p_acquire.elapsed()));
                        crate::probe::mark("rf:skipped", 1);
                    }
                    if reconfigure {
                        w.configure(&self.gpu)?;
                    }
                    let cpu = start.elapsed().saturating_sub(acquire.elapsed());
                    #[cfg(feature = "dev-tools")]
                    let cpu = cpu.saturating_sub(p_acquire.own_before(p_own));
                    return Ok(timing(cpu, outcome));
                }
                Acquisition::Lost => return Err(RenderError::SurfaceLost),
            },
            Output::Offscreen { view, .. } => {
                let device = self.gpu.device();
                #[cfg(feature = "dev-tools")]
                let wait = self.offscreen_wait;
                #[cfg(not(feature = "dev-tools"))]
                let wait = Some(OFFSCREEN_FRAME_WAIT);
                #[cfg(feature = "dev-tools")]
                let mut p_polled = false;
                #[cfg(feature = "dev-tools")]
                let p_adm = crate::probe::Span::start();
                let skipped = offscreen_skip(&mut self.pacer, |previous| {
                    #[cfg(feature = "dev-tools")]
                    {
                        p_polled = true;
                    }
                    #[cfg(feature = "dev-tools")]
                    let p_paced = Instant::now();
                    let done = !matches!(
                        device.poll(wgpu::PollType::Wait {
                            submission_index: Some(previous.clone()),
                            timeout: wait,
                        }),
                        Err(wgpu::PollError::Timeout)
                    );
                    #[cfg(feature = "dev-tools")]
                    crate::probe::gpu_wait(p_paced.elapsed(), wait, true);
                    done
                });
                #[cfg(feature = "dev-tools")]
                if crate::probe::POST.load(std::sync::atomic::Ordering::Relaxed) > 0 {
                    crate::probe::mark("pd:admit_us", crate::probe::us(p_adm.elapsed()));
                }
                #[cfg(feature = "dev-tools")]
                if crate::probe::frame_armed() {
                    crate::probe::mark("rf:output", 1);
                    crate::probe::mark("rf:polled", i64::from(p_polled));
                    crate::probe::mark("rf:bound_us", wait.map_or(-1, crate::probe::us));
                    if skipped.is_some() {
                        crate::probe::arm_frame(false);
                        crate::probe::mark("rf:wait_us", crate::probe::us(p_acquire.elapsed()));
                        crate::probe::mark("rf:skipped", 1);
                    }
                }
                if let Some(outcome) = skipped {
                    let cpu = start.elapsed().saturating_sub(acquire.elapsed());
                    #[cfg(feature = "dev-tools")]
                    let cpu = cpu.saturating_sub(p_acquire.own_before(p_own));
                    return Ok(timing(cpu, outcome));
                }
                (None, view.clone())
            }
        };
        let acquired = acquire.elapsed();
        #[cfg(feature = "dev-tools")]
        let acquired = acquired.saturating_sub(p_acquire.own_since());
        #[cfg(feature = "dev-tools")]
        if crate::probe::frame_armed() {
            crate::probe::arm_frame(false);
            if frame.is_some() {
                crate::probe::mark("rf:output", 0);
            }
            crate::probe::mark("rf:wait_us", crate::probe::us(acquired));
            crate::probe::mark("rf:skipped", 0);
        }
        crate::upload::write_buffer_unpaced(
            &self.gpu,
            instances,
            0,
            bytemuck::cast_slice(staging.instances()),
        );
        let half = projection.half();
        if self.bindings.uploaded != Some(half) {
            let [hx, hy] = half;
            crate::upload::write_buffer_unpaced(
                &self.gpu,
                &self.bindings.projection,
                0,
                bytemuck::cast_slice(&[hx, hy, 0.0, 0.0]),
            );
            self.bindings.uploaded = Some(half);
        }
        let [x, y, w, h] = projection.viewport();
        let full = [0, 0, self.size.0, self.size.1];
        let mut encoder = self
            .gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        self.video.record(&mut encoder);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_viewport(x, y, w, h, 0.0, 1.0);
            pass.set_bind_group(0, atlas_bind, &[]);
            pass.set_bind_group(1, &self.bga.bind, &[]);
            pass.set_bind_group(crate::video::GROUP, &self.video.bind, &[]);
            pass.set_vertex_buffer(0, instances.slice(..));
            let mut scissor = full;
            for run in staging.batch().runs() {
                let end = run.end.min(staged);
                if run.start >= end {
                    break;
                }
                let rect = match staging.run_scissor(run) {
                    Scissor::Full => full,
                    Scissor::Rect(rect) => rect,
                    Scissor::Empty => continue,
                };
                if rect != scissor {
                    let [x, y, w, h] = rect;
                    pass.set_scissor_rect(x, y, w, h);
                    scissor = rect;
                }
                pass.set_pipeline(match run.key.blend {
                    Blend::Alpha => &self.alpha,
                    Blend::Add => &self.additive,
                    Blend::Multiply => &self.multiply,
                });
                pass.draw(0..4, run.start..end);
                #[cfg(feature = "dev-tools")]
                {
                    p_drew = true;
                }
            }
        }
        for text in texts {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("menu text"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            text.render(&mut pass).map_err(RenderError::Text)?;
        }
        #[cfg(feature = "dev-tools")]
        let selection = selection_frame(
            on,
            Self::screen(ScreenKind::Selection)
                .and_then(|i| self.screens.get(i))
                .is_some_and(Option::is_some),
        );
        #[cfg(feature = "dev-tools")]
        let tapped = match (&frame, &self.present_tap) {
            (Some(t), Some(tap)) if tap.wanted(selection) && selection => Some((
                Arc::clone(tap),
                self.chain().cloned(),
                crate::present_tap::record(
                    self.gpu.device(),
                    &mut encoder,
                    &t.texture,
                    self.format,
                ),
            )),
            _ => None,
        };
        #[cfg(feature = "dev-tools")]
        let p_s = crate::probe::Span::start();
        let (number, submitted) = self.gpu.submit([encoder.finish()]);
        #[cfg(feature = "dev-tools")]
        let p_submitted = crate::probe::on().then(Instant::now);
        #[cfg(feature = "dev-tools")]
        let p_submit = p_s.elapsed();
        self.stamp_drawn(on, number);
        let cpu = start.elapsed() - acquired;
        #[cfg(feature = "dev-tools")]
        let cpu = cpu.saturating_sub(crate::probe::own_time().saturating_sub(p_own));
        // The probe's readings allocate inside wgpu: taken after the frame's time.
        #[cfg(feature = "dev-tools")]
        if let Some(submitted) = p_submitted {
            self.probe_after_submit(p_first.filter(|_| p_drew), p_submit, cpu, submitted);
        }
        let mut out = timing(cpu, FrameOutcome::Shown);
        match frame {
            Some(t) => {
                #[cfg(feature = "dev-tools")]
                let before = tapped.as_ref().and_then(|(_, chain, _)| {
                    // SAFETY: a plain query of the live swap chain.
                    chain
                        .as_ref()
                        .and_then(|c| unsafe { c.GetLastPresentCount() }.ok())
                });
                #[cfg(feature = "dev-tools")]
                let pre_qpc = crate::present_tap::qpc_now();
                self.gpu.queue().present(t);
                #[cfg(feature = "dev-tools")]
                {
                    let post_qpc = crate::present_tap::qpc_now();
                    self.present_stamps = self.chain().map(|c| crate::PresentStamps {
                        pre_qpc,
                        post_qpc,
                        swap_chain: windows::core::Interface::as_raw(c) as usize,
                    });
                }
                out.present_count = self.chain().and_then(|c| {
                    // SAFETY: a plain query of the live swap chain.
                    unsafe { c.GetLastPresentCount() }.ok()
                });
                #[cfg(feature = "dev-tools")]
                if let Some((tap, chain, copy)) = tapped {
                    // SAFETY: a plain query of the live swap chain.
                    let after = chain.and_then(|c| unsafe { c.GetLastPresentCount() }.ok());
                    tap.presented(before, after);
                    tap.deliver(
                        copy.and_then(|c| {
                            crate::present_tap::read(self.gpu.device(), &c, submitted)
                        }),
                    );
                }
            }
            None => {
                self.pacer.submitted(submitted);
                #[cfg(feature = "dev-tools")]
                {
                    self.present_stamps = None;
                }
            }
        }
        Ok(out)
    }

    fn stamp_drawn(&self, on: Draw, number: u64) {
        match on {
            Draw::Play => self.atlas.mark(number),
            Draw::Slot(i) => match self.screens.get(i).and_then(Option::as_ref) {
                Some(slot) => {
                    slot.resources.atlas.mark(number);
                    if Self::screen(ScreenKind::Selection) == Some(i)
                        && let Some(pool) = &self.pool
                    {
                        pool.mark(number);
                    }
                }
                None => self.atlas.mark(number),
            },
            Draw::Pending => match &self.pending {
                Some(Pending {
                    res: PendingRes::Own(r),
                    ..
                }) => r.atlas.mark(number),
                _ => self.atlas.mark(number),
            },
        }
    }

    #[cfg(feature = "dev-tools")]
    pub fn set_present_tap(
        &mut self,
        tap: Arc<dyn crate::present_tap::PresentTap>,
    ) -> Result<(), crate::present_tap::TapError> {
        use crate::present_tap::TapError;
        let Output::Window(w) = &mut self.output else {
            return Err(TapError::Unsupported(
                "an offscreen target presents no frame",
            ));
        };
        if !w.copy_src {
            return Err(TapError::Unsupported(
                "the surface's images cannot be copied from",
            ));
        }
        w.config.usage |= wgpu::TextureUsages::COPY_SRC;
        w.configure(&self.gpu).map_err(TapError::Configure)?;
        self.present_tap = Some(tap);
        Ok(())
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn present_stamps(&self) -> Option<crate::PresentStamps> {
        self.present_stamps
    }

    fn chain(&self) -> Option<&IDXGISwapChain3> {
        match &self.output {
            Output::Window(w) => w.chain.as_ref(),
            Output::Offscreen { .. } => None,
        }
    }

    #[must_use]
    pub fn presentation(&self) -> Option<Presentation> {
        let Output::Window(w) = &self.output else {
            return None;
        };
        Some(match w.config.present_mode {
            wgpu::PresentMode::Fifo => Presentation {
                sync_interval: 1,
                tearing: false,
            },
            wgpu::PresentMode::FifoRelaxed => Presentation {
                sync_interval: 1,
                tearing: true,
            },
            wgpu::PresentMode::Immediate => Presentation {
                sync_interval: 0,
                tearing: true,
            },
            _ => Presentation {
                sync_interval: 0,
                tearing: false,
            },
        })
    }

    #[must_use]
    pub fn frame_statistics(&self) -> Option<FrameStatistics> {
        let chain = self.chain()?;
        let mut s = DXGI_FRAME_STATISTICS::default();
        // SAFETY: the live swap chain writes one struct.
        unsafe { chain.GetFrameStatistics(&raw mut s) }.ok()?;
        Some(FrameStatistics {
            present_count: s.PresentCount,
            present_refresh_count: s.PresentRefreshCount,
            sync_refresh_count: s.SyncRefreshCount,
            sync_qpc_time: s.SyncQPCTime,
        })
    }

    #[must_use]
    #[expect(
        clippy::expect_used,
        clippy::indexing_slicing,
        reason = "read-back for frame dumps and tests, outside play: a failed map is a GPU fault, and each row lies inside the padded buffer"
    )]
    pub fn read_back(&self) -> Vec<u8> {
        let Output::Offscreen { texture, .. } = &self.output else {
            return Vec::new();
        };
        let device = self.gpu.device();
        let (width, height) = self.size;
        let row = width * 4;
        let padded =
            row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("read back"),
            size: u64::from(padded * height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(height),
                },
            },
            extent(width, height),
        );
        self.gpu.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |r| r.expect("map the read back"));
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("wait for the read back");
        let data = slice.get_mapped_range().expect("mapped read back");
        let mut out = Vec::with_capacity((row * height) as usize);
        for y in 0..height as usize {
            let start = y * padded as usize;
            out.extend_from_slice(&data[start..start + row as usize]);
        }
        out
    }
}

const HOLDERS: usize = 5 + ENTRIES;

#[cfg(feature = "dev-tools")]
const STEP_LOG: usize = 8;

/// Valid while its renderer's swap chain is (only reconfigured through
/// `&mut Renderer`).
#[derive(Clone, Copy, Debug)]
pub enum GrantProbe {
    Waitable(usize),
    #[cfg(any(test, feature = "dev-tools"))]
    Flag(&'static std::sync::atomic::AtomicBool),
}

impl GrantProbe {
    #[must_use]
    pub fn ready(&self) -> bool {
        match *self {
            // SAFETY: the live swap chain's handle, see the type.
            Self::Waitable(h) => unsafe {
                WaitForSingleObject(HANDLE(h as *mut _), 0) == WAIT_OBJECT_0
            },
            #[cfg(any(test, feature = "dev-tools"))]
            Self::Flag(f) => f.swap(false, std::sync::atomic::Ordering::SeqCst),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrantWait {
    Granted,
    Paced,
    NoWaitable,
}

fn pace_bound(pace: Duration) -> u32 {
    u32::try_from(pace.as_millis().saturating_add(1)).unwrap_or(u32::MAX)
}

struct PaceTimer(HANDLE);

impl PaceTimer {
    /// `None` where the system makes none: the wait then uses its own
    /// bound alone.
    fn new() -> Option<Self> {
        // SAFETY: plain timer creation; the handle is owned by the value.
        unsafe {
            CreateWaitableTimerExW(
                None,
                windows::core::PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .ok()
        .map(Self)
    }

    fn set(&self, us: i64) -> windows::core::Result<()> {
        let due = -us.saturating_mul(10);
        // SAFETY: a valid timer handle and no completion routine.
        unsafe { SetWaitableTimer(self.0, &due, 0, None, None, false) }
    }
}

// SAFETY: a waitable timer handle may be set, waited on and closed from any
// thread; the renderer that owns it is moved to its thread whole.
unsafe impl Send for PaceTimer {}

impl Drop for PaceTimer {
    fn drop(&mut self) {
        // SAFETY: the handle is this value's, closed once.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(any(test, feature = "dev-tools"))]
#[derive(Clone, Copy, Debug)]
pub struct UploadTiming {
    pub written: Duration,
    pub done: Option<Duration>,
}

const OFFSCREEN_FRAME_WAIT: Duration = Duration::from_millis(100);

fn finish_uploads(gpu: &Gpu) -> Result<(), RenderError> {
    gpu.submit([]);
    wait_for_gpu(gpu)
}

/// A buffer whose usage mixes both map modes, which every device's validation refuses.
#[cfg(any(test, feature = "dev-tools"))]
fn pool_fault(gpu: &Gpu) {
    let _ = gpu.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("refused"),
        size: 4,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE,
        mapped_at_creation: false,
    });
}

#[derive(Clone, Copy)]
struct ChartSeams {
    #[cfg(any(test, feature = "dev-tools"))]
    refuse: bool,
    #[cfg(test)]
    fault: Option<fn(&Gpu)>,
}

fn write_chart_set(
    gpu: &Gpu,
    renderer: u64,
    installation: &Installation,
    atlas: &mut AtlasTexture,
    images: [Option<&skin_model::chart_image::Fitted>; 3],
    set: u64,
    seams: ChartSeams,
) -> Result<(skin_model::chart_image::ChartTable, bool), RenderError> {
    use skin_model::chart_image::{ChartImage, ChartKey, ChartTable, ChartUv};
    #[cfg(not(any(test, feature = "dev-tools")))]
    let _ = seams;
    let bundle = installation.bundle();
    let (Some(layer), Some(at)) = (bundle.chart_layer(), atlas.chart_layer()) else {
        return Err(RenderError::NoChartLayer);
    };
    if u32::from(layer) != at {
        return Err(RenderError::NoChartLayer);
    }
    let key = ChartKey {
        renderer,
        installation: installation.loading().id(),
        atlas: bundle.atlas_id().0,
        generation: atlas.serial(),
    };
    let side = atlas.side();
    let mut uvs = [None; 3];
    for (which, image) in ChartImage::ALL.into_iter().zip(images) {
        let Some(f) = image else {
            continue;
        };
        let uv = ChartUv::of(f, which, side, layer)
            .filter(|_| u32::try_from(f.levels().len()).ok() == Some(atlas.levels()));
        let Some(uv) = uv else {
            atlas.set_chart_set(None);
            return Err(RenderError::ChartImage { which });
        };
        if let Some(slot) = uvs.get_mut(which.index()) {
            *slot = Some(uv);
        }
    }
    let [stage, back, banner] = uvs;
    let table = ChartTable::new(stage, back, banner).keyed(key);
    if atlas.chart_set() == Some(set) {
        #[cfg(feature = "dev-tools")]
        crate::probe::cmark!("ci", "skipped", 1);
        return Ok((table, false));
    }
    atlas.set_chart_set(None);
    #[cfg(any(test, feature = "dev-tools"))]
    if seams.refuse {
        return Err(RenderError::ChartImage {
            which: ChartImage::Stage,
        });
    }
    for (which, image) in ChartImage::ALL.into_iter().zip(images) {
        let (Some(f), Some((origin, _))) = (image, which.slot(side)) else {
            continue;
        };
        #[cfg(feature = "dev-tools")]
        let p_w = crate::probe::Span::start();
        let ((), refused) = skin_atlas::scoped(gpu.device(), || {
            for ((k, bytes), level) in (0_u32..).zip(f.levels()).zip(0..) {
                let Some(size) = f.level_size(level) else {
                    continue;
                };
                crate::upload::write_unpaced(
                    gpu,
                    &crate::upload::Band {
                        texture: atlas.texture(),
                        layer: at,
                        level: k,
                        origin: origin.map(|o| o >> k),
                        size,
                        bytes,
                    },
                );
            }
            #[cfg(test)]
            if let Some(fault) = seams.fault {
                fault(gpu);
            }
            let (n, _) = gpu.submit([]);
            atlas.mark(n);
        });
        #[cfg(feature = "dev-tools")]
        let p_v = crate::probe::Span::start();
        let waited = wait_for_gpu(gpu);
        #[cfg(feature = "dev-tools")]
        crate::probe::chart_image(
            which.index(),
            || f.levels().iter().map(|l| l.len()).sum(),
            p_w,
            p_v,
        );
        if waited.is_err() || gpu.lost() {
            return Err(waited.err().unwrap_or(RenderError::DeviceLost));
        }
        if let Some(e) = refused {
            return Err(RenderError::Atlas(UploadError::Device(e)));
        }
    }
    atlas.set_chart_set(Some(set));
    Ok((table, true))
}

pub(crate) fn wait_for_gpu(gpu: &Gpu) -> Result<(), RenderError> {
    let made = gpu.latest();
    #[cfg(feature = "dev-tools")]
    let start = Instant::now();
    let waited = gpu
        .device()
        .poll(wgpu::PollType::wait_indefinitely())
        .map(|_| gpu.saw(made))
        .map_err(RenderError::Poll);
    #[cfg(feature = "dev-tools")]
    crate::probe::gpu_wait(start.elapsed(), None, false);
    waited
}

#[must_use]
pub fn letterbox(width: u32, height: u32) -> [f32; 4] {
    let (w, h) = (width as f32, height as f32);
    let s = (w / WIDTH).min(h / HEIGHT);
    let (vw, vh) = (WIDTH * s, HEIGHT * s);
    [(w - vw) / 2.0, (h - vh) / 2.0, vw, vh]
}

fn offscreen(
    device: &wgpu::Device,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("offscreen"),
        size: extent(size.0, size.1),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

fn sizes(skin: &dyn PlaySkin) -> (u32, u32) {
    let least = MAX_SPRITES as u32;
    (skin.capacity().max(least), skin.run_capacity().max(least))
}

fn instance_bytes(instances: usize) -> u64 {
    u64::try_from(instances)
        .unwrap_or(u64::MAX)
        .saturating_mul(size_of::<Instance>() as u64)
}

fn instance_buffer(device: &wgpu::Device, instances: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("sprites"),
        size: instance_bytes(instances),
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

const fn extent(width: u32, height: u32) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

fn pipelines(
    gpu: &Gpu,
    format: wgpu::TextureFormat,
) -> (
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
    Bindings,
) {
    let device = gpu.device();
    let smooth = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("smooth"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..wgpu::SamplerDescriptor::default()
    });
    let nearest = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("nearest"),
        ..wgpu::SamplerDescriptor::default()
    });
    let projection = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("projection"),
        size: PROJECTION_BYTES,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("atlas"),
        entries: &atlas_entries(),
    });
    let bga = crate::bga::layout(device);
    // Written, so that wgpu does not clear it at its first draw.
    let placeholder = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("no chart pool"),
        size: extent(1, 1),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    crate::upload::write_unpaced(
        gpu,
        &crate::upload::Band {
            texture: &placeholder,
            layer: 0,
            level: 0,
            origin: [0, 0],
            size: [1, 1],
            bytes: &[0; 4],
        },
    );
    let placeholder = placeholder.create_view(&wgpu::TextureViewDescriptor {
        label: Some("no chart pool"),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..wgpu::TextureViewDescriptor::default()
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("sprites"),
        source: wgpu::ShaderSource::Wgsl(SPRITE_WGSL.into()),
    });
    let video = crate::video::layout(device);
    let (alpha, additive, multiply) =
        sprite_pipelines(device, &layout, &bga, &video, &module, format);
    let bindings = Bindings {
        layout,
        smooth,
        nearest,
        bga,
        video,
        projection,
        uploaded: None,
        placeholder,
    };
    (alpha, additive, multiply, bindings)
}

fn atlas_entries() -> [wgpu::BindGroupLayoutEntry; 5] {
    let sampler = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    };
    [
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
        sampler(1),
        sampler(2),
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
        wgpu::BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
    ]
}

#[cfg(test)]
pub(crate) fn sprite_layout_entries() -> [Vec<wgpu::BindGroupLayoutEntry>; 3] {
    [
        atlas_entries().to_vec(),
        crate::bga::entries().to_vec(),
        crate::video::entries().to_vec(),
    ]
}

fn sprite_pipelines(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    bga: &wgpu::BindGroupLayout,
    video: &wgpu::BindGroupLayout,
    module: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> (
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
) {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("sprites"),
        bind_group_layouts: &[Some(layout), Some(bga), Some(video)],
        immediate_size: 0,
    });
    let pipeline = |blend, fragment| {
        let attrs = wgpu::vertex_attr_array![
            0 => Float32x4,
            1 => Float32x4,
            2 => Float32x4,
            3 => Float32x3,
            4 => Uint32,
        ];
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sprites"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(fragment),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    };
    let alpha = pipeline(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING, "fs");
    // Colour source 1, destination 1; the alpha channel still over, not
    // `ADDITIVE`'s 1, 1.
    let additive = pipeline(
        wgpu::BlendState {
            alpha: wgpu::BlendComponent::OVER,
            ..wgpu::BlendState::ADDITIVE
        },
        "fs",
    );
    let multiply = pipeline(
        wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::Src,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        },
        "fs_multiply",
    );
    (alpha, additive, multiply)
}

const PROJECTION_BYTES: u64 = 16;

#[cfg(test)]
#[path = "pool_shader_tests.rs"]
mod pool_shader_tests;

#[cfg(test)]
#[path = "video_shader_tests.rs"]
mod video_shader_tests;

#[cfg(test)]
#[path = "pool_tests.rs"]
pub(crate) mod pool_tests;

#[cfg(test)]
#[path = "decision_label_tests.rs"]
mod decision_label_tests;

#[cfg(test)]
#[path = "configure_tests.rs"]
mod configure_tests;

#[cfg(test)]
#[path = "chart_upload_tests.rs"]
mod chart_upload_tests;

#[path = "creation.rs"]
mod creation;
#[path = "pages_upload.rs"]
mod pages_upload;
pub use pages_upload::{PagesBegun, PagesStep};

#[cfg(test)]
#[path = "pages_upload_tests.rs"]
mod pages_upload_tests;

#[cfg(test)]
#[path = "creation_tests.rs"]
mod creation_tests;

#[cfg(test)]
mod tests {
    use std::error::Error;

    use wgpu::wgc::instance as core;

    use super::{
        Acquisition, AtlasPages, ChartOutcome, ChartTarget, ClipTable, FrameOutcome, RenderError,
        Renderer, Target, acquisition, letterbox, offscreen_skip,
    };

    #[cfg(feature = "dev-tools")]
    #[test]
    fn only_a_selection_frame_is_a_tap_s() {
        use super::{Draw, selection_frame};
        let sel = Renderer::screen(skin_model::ScreenKind::Selection).unwrap();
        let other = Renderer::screen(skin_model::ScreenKind::Result).unwrap();
        assert!(selection_frame(Draw::Slot(sel), true));
        assert!(!selection_frame(Draw::Slot(sel), false));
        assert!(!selection_frame(Draw::Slot(other), true));
        assert!(!selection_frame(Draw::Play, true));
        assert!(!selection_frame(Draw::Pending, true));
    }
    use crate::pace::Pacer;
    use crate::text::MenuText;
    use crate::{AdapterChoice, Blend, SkinError, Sprite, UploadError, solid_uv};

    #[track_caller]
    fn the_cause<'e, T: Error + 'static>(e: &'e RenderError, step: &str) -> &'e T {
        assert_eq!(e.to_string(), step);
        let source = e.source().expect("the wrapped error is the source");
        assert!(!e.to_string().contains(&source.to_string()));
        assert!(source.source().is_none());
        source
            .downcast_ref::<T>()
            .expect("the source keeps its type")
    }

    #[test]
    fn an_acquisition_without_an_image_classifies_its_frame() {
        let skip = |current| match acquisition(current) {
            Acquisition::Skip {
                outcome,
                reconfigure,
            } => Some((outcome, reconfigure)),
            Acquisition::Image(_) | Acquisition::Lost => None,
        };
        assert_eq!(
            skip(wgpu::CurrentSurfaceTexture::Timeout),
            Some((FrameOutcome::Retry, false)),
            "a timed-out image"
        );
        assert_eq!(
            skip(wgpu::CurrentSurfaceTexture::Occluded),
            Some((FrameOutcome::Invisible, false)),
            "an occluded window"
        );
        assert_eq!(
            skip(wgpu::CurrentSurfaceTexture::Outdated),
            Some((FrameOutcome::Retry, true)),
            "an outdated swap chain"
        );
        for lost in [
            wgpu::CurrentSurfaceTexture::Lost,
            wgpu::CurrentSurfaceTexture::Validation,
        ] {
            assert!(matches!(acquisition(lost), Acquisition::Lost));
        }
    }

    #[test]
    fn an_offscreen_frame_skipped_is_tried_again() {
        let mut pacer = Pacer::default();
        assert_eq!(
            offscreen_skip(&mut pacer, |_: &u32| false),
            None,
            "none pending"
        );
        pacer.submitted(1);
        assert_eq!(
            offscreen_skip(&mut pacer, |_| false),
            Some(FrameOutcome::Retry),
            "the frame before not done"
        );
        assert_eq!(
            offscreen_skip(&mut pacer, |_| true),
            None,
            "the frame before done"
        );
    }

    #[test]
    fn wrapped_failures_are_the_source() {
        let adapter = RenderError::Adapter(wgpu::RequestAdapterError::EnvNotSet);
        assert_eq!(
            the_cause::<wgpu::RequestAdapterError>(&adapter, "adapter"),
            &wgpu::RequestAdapterError::EnvNotSet
        );

        let unsupported = core::RequestDeviceError::UnsupportedFeature(wgpu::Features::empty());
        let text = unsupported.to_string();
        let device = RenderError::Device(unsupported.into());
        let source = the_cause::<wgpu::RequestDeviceError>(&device, "device");
        assert_eq!(source.to_string(), text);

        let poll = RenderError::Poll(wgpu::PollError::Timeout);
        let source = the_cause::<wgpu::PollError>(&poll, "device");
        assert!(matches!(source, wgpu::PollError::Timeout));

        let mismatch = core::CreateSurfaceError::MismatchingDisplayHandle;
        let text = mismatch.to_string();
        let surface = RenderError::Surface(mismatch.into());
        let source = the_cause::<wgpu::CreateSurfaceError>(&surface, "surface");
        assert_eq!(source.to_string(), text);

        let skin = SkinError {
            reason: "the chart has too many lanes".to_owned(),
        };
        let e = RenderError::Skin(skin.clone());
        assert_eq!(the_cause::<SkinError>(&e, "skin"), &skin);

        let e = RenderError::Atlas(UploadError::Side {
            side: 100,
            max: 8_192,
        });
        let source = the_cause::<UploadError>(&e, "atlas");
        assert!(matches!(source, UploadError::Side { side: 100, .. }));

        let changed = glyphon::RenderError::ScreenResolutionChanged;
        let e = RenderError::Text(changed);
        assert_eq!(the_cause::<glyphon::RenderError>(&e, "text"), &changed);
    }

    #[test]
    fn leaf_failures_name_their_reason() {
        assert!(RenderError::SurfaceLost.source().is_none());
        assert!(RenderError::SurfaceUnsupported.source().is_none());
        let e = RenderError::OtherRenderersText;
        assert!(e.source().is_none());
        assert_eq!(e.to_string(), "text: made for another renderer");
        let e = RenderError::NoSoftwareAdapter {
            names: vec!["GPU".to_owned()],
        };
        assert_eq!(e.to_string(), "adapter: no WARP adapter among [\"GPU\"]");
        let e = RenderError::Capacity {
            sprites: 9_000,
            max: 256,
        };
        assert!(e.source().is_none());
        assert_eq!(
            e.to_string(),
            "capacity: 9000 sprites, past the device's 256 bytes"
        );
    }

    #[test]
    fn letterbox_fits_the_layout_centered() {
        assert_eq!(letterbox(1920, 1080), [0.0, 0.0, 1920.0, 1080.0]);
        assert_eq!(letterbox(960, 540), [0.0, 0.0, 960.0, 540.0]);
        assert_eq!(letterbox(1280, 1024), [0.0, 152.0, 1280.0, 720.0]);
        assert_eq!(letterbox(2560, 1080), [320.0, 0.0, 1920.0, 1080.0]);
    }

    #[test]
    fn both_blends_composite_alpha_over() {
        let mut r = Renderer::new(
            Target::Offscreen {
                width: 960,
                height: 540,
            },
            AdapterChoice::Warp,
        )
        .expect("WARP renderer");
        #[cfg(feature = "dev-tools")]
        assert_eq!(r.choice(), AdapterChoice::Warp);
        assert_eq!(r.gpu().adapter().device_type, wgpu::DeviceType::Cpu);
        r.clear = wgpu::Color::TRANSPARENT;
        let solid = |rect, alpha| Sprite {
            rect,
            uv: solid_uv(),
            color: [1.0, 1.0, 1.0, alpha],
            ..Sprite::default()
        };
        let text = MenuText::new(&r);
        let timing = r
            .menu_frame(
                |b| {
                    b.push(Blend::Alpha, solid([0.0, 0.0, 400.0, 400.0], 0.5));
                    b.push(Blend::Alpha, solid([0.0, 0.0, 200.0, 400.0], 0.25));
                    b.push(Blend::Add, solid([200.0, 0.0, 200.0, 400.0], 0.25));
                },
                &text,
            )
            .unwrap();
        assert!(timing.presented());
        let pixels = r.read_back();
        let alpha = |x: usize| pixels[(100 * 960 + x) * 4 + 3];
        assert!(alpha(50).abs_diff(159) <= 2, "alpha blend: {}", alpha(50));
        assert!(alpha(150).abs_diff(159) <= 2, "additive: {}", alpha(150));
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn the_debug_clear_shows_where_nothing_was_drawn() {
        let mut r = Renderer::new(
            Target::Offscreen {
                width: 960,
                height: 540,
            },
            AdapterChoice::Warp,
        )
        .expect("WARP renderer");
        r.set_debug_clear();
        let black = Sprite {
            rect: [0.0, 0.0, 400.0, 400.0],
            uv: solid_uv(),
            color: [0.0, 0.0, 0.0, 1.0],
            ..Sprite::default()
        };
        let text = MenuText::new(&r);
        let timing = r
            .menu_frame(
                |b| {
                    b.push(Blend::Alpha, black);
                },
                &text,
            )
            .unwrap();
        assert!(timing.presented());
        let pixels = r.read_back();
        let rgb = |x: usize, y: usize| {
            let i = (y * 960 + x) * 4;
            [pixels[i], pixels[i + 1], pixels[i + 2]]
        };
        assert_eq!(rgb(50, 100), [0, 0, 0], "the drawn black");
        assert_eq!(rgb(600, 400), Renderer::DEBUG_CLEAR, "the cleared canvas");
    }

    #[test]
    fn multiply_takes_the_straight_colour_and_keeps_the_alpha() {
        let mut r = Renderer::new(
            Target::Offscreen {
                width: 960,
                height: 540,
            },
            AdapterChoice::Warp,
        )
        .expect("WARP renderer");
        r.clear = wgpu::Color::TRANSPARENT;
        let levels: Vec<Vec<u8>> = [128_usize, 64, 32, 16]
            .iter()
            .map(|s| [64, 64, 64, 128].repeat(s * s))
            .collect();
        let page: crate::PageLevels<'_> = [&levels[0], &levels[1], &levels[2], &levels[3]];
        let pages = AtlasPages {
            side: 128,
            pages: &[page],
            text_layer: false,
            chart_layer: false,
        };
        r.install_atlas(&pages, ClipTable::default()).unwrap();
        let sprite = |x, color| Sprite {
            rect: [x, 0.0, 200.0, 400.0],
            uv: solid_uv(),
            color,
            ..Sprite::default()
        };
        let empty = 4.5 / 128.0;
        let text = MenuText::new(&r);
        let timing = r
            .menu_frame(
                |b| {
                    let mut under = sprite(0.0, [0.8, 0.6, 0.4, 0.5]);
                    under.rect = [0.0, 0.0, 800.0, 400.0];
                    b.push(Blend::Alpha, under);
                    b.push(Blend::Multiply, sprite(0.0, [0.5, 0.5, 0.5, 1.0]));
                    b.push(Blend::Multiply, sprite(200.0, [0.5, 0.5, 0.5, 0.25]));
                    b.push(
                        Blend::Multiply,
                        Sprite {
                            uv: [0.5; 4],
                            layer: 1,
                            ..sprite(400.0, [1.0; 4])
                        },
                    );
                    b.push(
                        Blend::Multiply,
                        Sprite {
                            uv: [empty; 4],
                            ..sprite(600.0, [1.0; 4])
                        },
                    );
                },
                &text,
            )
            .unwrap();
        assert!(timing.presented());
        let pixels = r.read_back();
        let at = |x: usize| -> [u8; 4] {
            let i = (100 * 960 + x) * 4;
            pixels[i..i + 4].try_into().unwrap()
        };
        let near = |got: [u8; 4], want: [u8; 4], what: &str| {
            assert!(
                got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 2),
                "{what}: {got:?}, expected {want:?}"
            );
        };
        near(at(50), [51, 38, 26, 128], "opaque tint");
        near(at(150), [51, 38, 26, 128], "translucent tint");
        near(at(250), [51, 38, 26, 128], "translucent texel");
        near(at(350), [0, 0, 0, 128], "transparent texel");
    }

    #[test]
    fn a_refused_instance_buffer_keeps_the_installation() {
        use crate::test_common::{GAUGES, attempt, context, input, offscreen, view};
        use crate::test_decl::{Look, bundle};
        use bms_model::TimeUs;

        let chart = bms_model::ChartBuilder::new(120_000).build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut r = offscreen(1_920, 1_080);
        let (a, _) = bundle(&r, dir.path(), &Look::left([255, 0, 0, 255]));
        let (b, _) = bundle(&r, dir.path(), &Look::left([0, 0, 255, 255]));
        let ctx = context(&GAUGES, false);
        let token = r.stage(&a, &attempt(&r, &chart, &ctx), 1).unwrap();
        r.commit(token).unwrap();
        let generation = r.resource_generation();

        r.buffer_fault = true;
        let e = r.stage(&b, &attempt(&r, &chart, &ctx), 2).unwrap_err();
        r.buffer_fault = false;
        assert!(
            matches!(e, RenderError::Atlas(UploadError::Device(_))),
            "{e:?}"
        );
        assert!(e.is_refusal());
        assert!(r.staged().is_none());
        assert_eq!(r.resource_generation(), generation);
        let v = view(0, 0);
        let timing = r.frame(&input(&v, TimeUs(0), TimeUs(0), &[])).unwrap();
        assert_eq!(timing.sprites, 1);
        let p = r.read_back();
        let at = |x: u32| {
            let [r, _, b] = crate::test_common::rgb_at(&p, 1_920, (x, 540));
            [r, b]
        };
        assert_eq!((at(480), at(1_440)), ([255, 0], [0, 0]));
    }

    #[test]
    fn a_slot_is_projected_at_its_commit() {
        use crate::Scissor;
        use crate::test_common::offscreen;
        use crate::test_decl::{Look, bundle};
        use skin_model::{ClipId, ScreenKind};

        let slot = |r: &Renderer| {
            let i = Renderer::screen(ScreenKind::Selection).unwrap();
            let slot = r.screens.get(i).and_then(Option::as_ref).unwrap();
            (
                slot.resources.staging.projection(),
                slot.resources.staging.scissor(Some(ClipId(0))),
            )
        };
        let dir = tempfile::tempdir().unwrap();
        let mut r = offscreen(1_920, 1_080);
        let (green, _) = bundle(&r, dir.path(), &Look::left([0, 255, 0, 255]));
        let token = r.install(ScreenKind::Selection, &green, 1).unwrap();
        r.resize(960, 540);
        r.commit(token).unwrap();
        let (projection, scissor) = slot(&r);
        assert_eq!(projection.target(), [960, 540]);
        assert_eq!(projection.viewport(), [0.0, 0.0, 960.0, 540.0]);
        assert_eq!(scissor, Scissor::Rect([0, 0, 480, 540]));
        r.resize(1_920, 1_080);
        assert_eq!(slot(&r).1, Scissor::Rect([0, 0, 960, 1_080]));
    }

    #[test]
    fn a_refusal_after_the_texture_keeps_the_atlas() {
        let mut r = Renderer::new(
            Target::Offscreen {
                width: 960,
                height: 540,
            },
            AdapterChoice::Warp,
        )
        .expect("WARP renderer");
        let (l0, l1, l2, l3) = (
            vec![0u8; 256 * 256 * 4],
            vec![0u8; 128 * 128 * 4],
            vec![0u8; 64 * 64 * 4],
            vec![0u8; 32 * 32 * 4],
        );
        let page: crate::PageLevels<'_> = [&l0, &l1, &l2, &l3];
        let pages = AtlasPages {
            side: 256,
            pages: &[page],
            text_layer: false,
            chart_layer: false,
        };
        r.atlas_fault = Some(|gpu| {
            let _ = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                label: Some("refused"),
                size: 4,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE,
                mapped_at_creation: false,
            });
        });
        let e = r.install_atlas(&pages, ClipTable::default()).unwrap_err();
        assert!(
            matches!(e, RenderError::Atlas(UploadError::Device(_))),
            "{e:?}"
        );
        assert_eq!(r.atlas_size(), (128, 1));
        let text = MenuText::new(&r);
        let timing = r
            .menu_frame(
                |b| {
                    b.push(
                        Blend::Alpha,
                        Sprite {
                            rect: [0.0, 0.0, 400.0, 400.0],
                            uv: solid_uv(),
                            color: [1.0; 4],
                            ..Sprite::default()
                        },
                    );
                },
                &text,
            )
            .unwrap();
        assert!(timing.presented());
        let pixels = r.read_back();
        let i = (50 * 960 + 50) * 4;
        assert_eq!(&pixels[i..i + 3], &[255, 255, 255]);
        r.install_atlas(&pages, ClipTable::default()).unwrap();
        assert_eq!(r.atlas_size(), (256, 2));
    }

    #[test]
    fn the_built_in_atlas_reads_exactly_on_a_side_between_powers_of_two() {
        let mut r = Renderer::new(
            Target::Offscreen {
                width: 1_920,
                height: 1_080,
            },
            AdapterChoice::Warp,
        )
        .expect("WARP renderer");
        let draw = |r: &mut Renderer| {
            let text = MenuText::new(r);
            let whole = |rect| Sprite {
                rect,
                uv: [0.0, 0.0, 1.0, 1.0],
                color: [1.0; 4],
                ..Sprite::default()
            };
            let timing = r
                .menu_frame(
                    |b| {
                        b.push(Blend::Alpha, whole([0.0, 0.0, 128.0, 128.0]));
                        b.push(Blend::Alpha, whole([200.0, 0.0, 256.0, 256.0]));
                        b.push(Blend::Alpha, whole([500.0, 0.0, 64.0, 64.0]));
                    },
                    &text,
                )
                .unwrap();
            assert!(timing.presented());
            r.read_back()
        };
        let atlas = crate::atlas::build_atlas();
        let check = |pixels: &[u8]| {
            let mut opaque = 0;
            for y in 0..256_usize {
                for x in 0..564_usize {
                    let texel = if x < 128 && y < 128 {
                        Some((x, y))
                    } else if (200..456).contains(&x) {
                        Some(((x - 200) / 2, y / 2))
                    } else if x >= 500 && y < 64 {
                        Some((2 * (x - 500) + 1, 2 * y + 1))
                    } else {
                        None
                    };
                    let Some((tx, ty)) = texel else { continue };
                    let a = atlas[(ty * 128 + tx) * 4 + 3];
                    let i = (y * 1_920 + x) * 4;
                    let want = if a == 255 { [255; 3] } else { [0; 3] };
                    assert_eq!(&pixels[i..i + 3], &want, "pixel ({x}, {y})");
                    opaque += usize::from(a == 255);
                }
            }
            assert!(opaque > 1_000, "{opaque}");
        };
        check(&draw(&mut r));
        let (l0, l1, l2, l3) = (
            vec![0u8; 384 * 384 * 4],
            vec![0u8; 192 * 192 * 4],
            vec![0u8; 96 * 96 * 4],
            vec![0u8; 48 * 48 * 4],
        );
        let page: crate::PageLevels<'_> = [&l0, &l1, &l2, &l3];
        let pages = AtlasPages {
            side: 384,
            pages: &[page],
            text_layer: false,
            chart_layer: false,
        };
        r.install_atlas(&pages, ClipTable::default()).unwrap();
        assert_eq!(r.atlas_size(), (384, 2));
        check(&draw(&mut r));
    }
    #[derive(Debug)]
    struct Sized {
        rasters: std::sync::atomic::AtomicU32,
        fail_at: std::sync::atomic::AtomicU32,
    }

    impl crate::AttemptText for Sized {
        fn layout(
            &self,
            req: &skin_model::TextRequest,
            em_px: f32,
            _: crate::LineBounds,
        ) -> crate::LineFit {
            let size = if req.text.starts_with(['T', 'U', 'V']) {
                [2_032, 1_000]
            } else {
                [100, 50]
            };
            crate::LineFit::Fits(crate::LineLayout {
                font: req.font,
                size,
                ink: [0.0, 0.0, 1.0, 1.0],
                advance: 1.0,
                raster_em: em_px,
                glyphs: Box::new([]),
            })
        }

        fn raster(&self, _: &crate::LineLayout, out: &mut [u8]) -> Result<(), SkinError> {
            use std::sync::atomic::Ordering;
            let n = self.rasters.fetch_add(1, Ordering::SeqCst) + 1;
            if n == self.fail_at.load(Ordering::SeqCst) {
                return Err(SkinError {
                    reason: "an injected failure".to_owned(),
                });
            }
            out.fill(255);
            Ok(())
        }

        fn resident(&self) -> crate::TextResidency {
            crate::TextResidency::default()
        }
    }

    fn sized_bundle(
        r: &Renderer,
        n: usize,
    ) -> (
        tempfile::TempDir,
        std::sync::Arc<crate::SkinBundle>,
        std::sync::Arc<Sized>,
    ) {
        use crate::outline_support::{Value, folder, text, ttf};
        let refs = [10, 16, 13];
        let texts: Vec<_> = (0..n)
            .map(|i| {
                let value = refs
                    .get(i)
                    .map_or_else(|| Value::Literal(format!("x{i}")), |&r| Value::Ref(r));
                let y = i32::try_from(i).unwrap() * 60;
                text("f", 50, value, [0, y, 100, 50])
            })
            .collect();
        let font = crate::font_support::build(&crate::font_support::latin("Skin"));
        let dir = folder(&[("ttf.ttf", font)], &[ttf()], &texts);
        let producer = std::sync::Arc::new(Sized {
            rasters: std::sync::atomic::AtomicU32::new(0),
            fail_at: std::sync::atomic::AtomicU32::new(0),
        });
        let p = std::sync::Arc::clone(&producer);
        let b = crate::outline_support::bundle_with(r, dir.path(), move |_| {
            p as std::sync::Arc<dyn crate::AttemptText>
        });
        (dir, b, producer)
    }

    pub(super) fn labels<'a>(
        title: &'a str,
        artist: &'a str,
        genre: &'a str,
    ) -> skin_model::ChartText<'a> {
        skin_model::ChartText {
            title,
            subtitle: "",
            artist,
            subartist: "",
            genre,
        }
    }

    pub(super) fn stage_labels(
        r: &mut Renderer,
        b: &std::sync::Arc<crate::SkinBundle>,
        text: &skin_model::ChartText<'_>,
        request: u64,
    ) -> Result<super::PreparedToken, RenderError> {
        use crate::test_common::{GAUGES, context};
        let chart = bms_model::ChartBuilder::new(120_000).build().unwrap();
        let ctx = context(&GAUGES, false);
        let a = crate::AttemptInput {
            chart: &chart,
            context: &ctx,
            text,
            target: r.target(),
        };
        r.stage(b, &a, request)
    }

    /// A buffer whose usage mixes both map modes: every device's
    /// validation refuses it.
    pub(super) fn refuse(gpu: &crate::Gpu) {
        let _ = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("refused"),
            size: 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE,
            mapped_at_creation: false,
        });
    }

    fn read_text_layer(r: &Renderer, k: u32) -> Vec<u8> {
        read_layer(r, r.atlas.text_layer().unwrap(), k)
    }

    pub(super) fn chart_picture(
        which: skin_model::chart_image::ChartImage,
        side: u32,
        [w, h]: [u32; 2],
        [r, g, b]: [u8; 3],
    ) -> skin_model::chart_image::Fitted {
        let d = tempfile::tempdir().unwrap();
        let file = std::fs::File::create(d.path().join("p.png")).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let texels = [r, g, b, 255].repeat(usize::try_from(w * h).unwrap());
        e.write_header().unwrap().write_image_data(&texels).unwrap();
        let dir = skin_model::chart_image::ChartDir::new(d.path()).unwrap();
        let slot = which.slot(side).unwrap().1;
        skin_model::chart_image::read(&dir, "p.png", &[], slot, &|| false, &|_| None)
            .image
            .unwrap()
    }

    pub(super) fn chart_renderer() -> (Renderer, tempfile::TempDir, u32) {
        let dir = tempfile::tempdir().unwrap();
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let look = crate::test_decl::Look {
            chart: true,
            ..crate::test_decl::Look::left([255, 0, 0, 255])
        };
        let (b, _) = crate::test_decl::bundle(&r, dir.path(), &look);
        crate::test_common::install(&mut r, &b, 1);
        let side = b.side();
        (r, dir, side)
    }

    #[test]
    fn chart_images_are_written_at_their_slots_at_every_level() {
        use skin_model::chart_image::{ChartImage, ChartTable};
        let (mut r, _dir, side) = chart_renderer();
        let stage = chart_picture(ChartImage::Stage, side, [5, 3], [10, 20, 30]);
        let back = chart_picture(ChartImage::Back, side, [5, 3], [40, 50, 60]);
        assert_eq!(stage.padded(), [24, 24]);
        let table = r
            .publish_chart_images(ChartTarget::Committed, [Some(&stage), Some(&back), None])
            .unwrap();
        assert_eq!(
            r.chart_submissions,
            [(ChartImage::Stage, 0), (ChartImage::Back, 1)]
        );
        assert_eq!(r.chart_waits, 2);
        assert_eq!(
            r.chart_during_write,
            Some(None),
            "unavailable while written"
        );
        assert_eq!(
            r.installed.as_ref().unwrap().loading().chart_images(),
            Some(table)
        );
        assert_ne!(table, ChartTable::ABSENT);
        let layer = r.atlas.chart_layer().unwrap();
        for k in 0..4 {
            let level = read_layer(&r, layer, k);
            let s = side >> k;
            let at = |x: u32, y: u32| &level[((y * s + x) * 4) as usize..][..4];
            assert_eq!(
                at(0, 0),
                [10, 20, 30, 255],
                "level {k}: the stage file's origin"
            );
            let end = 24 >> k;
            assert_eq!(at(end - 1, end - 1), [10, 20, 30, 255], "level {k}");
            assert_eq!(at(end, 0), [0; 4], "level {k}: nothing past the allocation");
            assert_eq!(
                at(s / 2, 0),
                [40, 50, 60, 255],
                "level {k}: the back image's origin"
            );
            assert_eq!(at(s / 2 - 1, 0), [0; 4], "level {k}");
        }
        r.publish_chart_images(ChartTarget::Committed, [None, Some(&back), None])
            .unwrap();
        assert_eq!(
            r.chart_during_write,
            Some(None),
            "invalidated before the write"
        );
    }

    #[test]
    fn a_refused_chart_publication_leaves_the_images_absent() {
        use skin_model::chart_image::{ChartImage, ChartTable};
        let (mut r, _dir, side) = chart_renderer();
        let stage = chart_picture(ChartImage::Stage, side, [64, 64], [1, 2, 3]);
        r.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
            .unwrap();
        r.chart_fault = Some(refuse);
        let e = r
            .publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
            .unwrap_err();
        assert!(
            matches!(e, RenderError::Atlas(UploadError::Device(_))),
            "{e:?}"
        );
        assert!(e.is_refusal());
        let absent = ChartTable::ABSENT.keyed(r.chart_key().unwrap());
        let presented = || r.installed.as_ref().unwrap().loading().chart_images();
        assert_eq!(presented(), Some(absent));

        r.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
            .unwrap();
        let wide = chart_picture(ChartImage::Stage, side * 2, [side + 100, 8], [1, 2, 3]);
        let e = r
            .publish_chart_images(ChartTarget::Committed, [Some(&wide), None, None])
            .unwrap_err();
        assert!(
            matches!(
                e,
                RenderError::ChartImage {
                    which: ChartImage::Stage
                }
            ),
            "{e:?}"
        );
        assert!(e.is_refusal());
        let presented = r.installed.as_ref().unwrap().loading().chart_images();
        assert_eq!(presented, Some(absent));
    }

    #[test]
    fn a_device_lost_during_a_chart_publication_publishes_nothing() {
        use skin_model::chart_image::ChartImage;
        let (mut r, _dir, side) = chart_renderer();
        let stage = chart_picture(ChartImage::Stage, side, [64, 64], [1, 2, 3]);
        r.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
            .unwrap();
        r.chart_fault = Some(|gpu| gpu.device().destroy());
        let e = r
            .publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
            .unwrap_err();
        assert!(!e.is_refusal(), "{e:?}");
        assert!(r.gpu.lost());
        assert_eq!(r.installed.as_ref().unwrap().loading().chart_images(), None);
        assert_eq!(r.valid_chart(), None);
    }

    #[test]
    fn each_chart_failure_tells_what_it_left() {
        use skin_model::chart_image::ChartImage;
        let internal = || {
            RenderError::Atlas(UploadError::Device(wgpu::Error::Internal {
                source: "internal".into(),
                description: "internal".to_owned(),
            }))
        };
        assert_eq!(internal().chart_outcome(), ChartOutcome::Absent);
        assert!(!internal().is_refusal(), "not a refusal, yet absent");
        assert_eq!(
            RenderError::ChartImage {
                which: ChartImage::Back
            }
            .chart_outcome(),
            ChartOutcome::Absent
        );
        assert_eq!(
            RenderError::DeviceLost.chart_outcome(),
            ChartOutcome::Unavailable
        );
        assert_eq!(
            RenderError::ChartChanged.chart_outcome(),
            ChartOutcome::Unavailable
        );
        assert_eq!(
            RenderError::NoChartLayer.chart_outcome(),
            ChartOutcome::NoTarget
        );

        let (mut r, _dir, side) = chart_renderer();
        let stage = chart_picture(ChartImage::Stage, side, [64, 64], [1, 2, 3]);
        r.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
            .unwrap();
        r.chart_wait_fault = Some(|| RenderError::Poll(wgpu::PollError::Timeout));
        let e = r
            .publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
            .unwrap_err();
        assert!(matches!(e, RenderError::Poll(_)), "{e:?}");
        assert_eq!(e.chart_outcome(), ChartOutcome::Unavailable);
        assert_eq!(r.installed.as_ref().unwrap().loading().chart_images(), None);
        assert_eq!(r.valid_chart(), None);
    }

    #[test]
    fn a_staged_absence_on_a_lost_device_is_refused() {
        let (mut r, _dir, _side) = chart_renderer();
        let dir = tempfile::tempdir().unwrap();
        let look = crate::test_decl::Look {
            chart: true,
            ..crate::test_decl::Look::left([0, 0, 255, 255])
        };
        let (b, _) = crate::test_decl::bundle(&r, dir.path(), &look);
        let text = labels("T", "A", "G");
        let token = stage_labels(&mut r, &b, &text, 2).unwrap();
        r.gpu.device().destroy();
        // The device reports its loss at its next poll.
        let _ = r.gpu.device().poll(wgpu::PollType::wait_indefinitely());
        assert!(r.gpu.lost());
        let e = r
            .publish_chart_absent(ChartTarget::Staged(token))
            .unwrap_err();
        assert!(matches!(e, RenderError::DeviceLost), "{e:?}");
        assert_eq!(e.chart_outcome(), ChartOutcome::Unavailable);
        assert_eq!(r.pending.as_ref().map(|p| p.chart), Some(None));
    }

    #[test]
    fn a_loss_after_publication_leaves_no_drawable_copy() {
        use skin_model::chart_image::ChartImage;
        let (mut r, _dir, side) = chart_renderer();
        let stage = chart_picture(ChartImage::Stage, side, [64, 64], [1, 2, 3]);
        let table = r
            .publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
            .unwrap();
        assert!(table.drawable(r.chart_key()));
        r.gpu.device().destroy();
        // The device reports its loss at its next poll.
        let _ = r.gpu.device().poll(wgpu::PollType::wait_indefinitely());
        assert!(r.gpu.lost());
        assert_eq!(r.chart_key(), None);
        let copy = r.installed.as_ref().unwrap().loading().chart_images();
        assert_eq!(copy, Some(table), "the copy is still there");
        assert!(!table.drawable(r.chart_key()), "but draws nowhere");
        let e = r
            .publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
            .unwrap_err();
        assert!(matches!(e, RenderError::DeviceLost), "{e:?}");
    }

    #[test]
    fn an_atlas_upload_after_publication_leaves_no_drawable_copy() {
        use skin_model::chart_image::ChartImage;
        let (mut r, _dir, side) = chart_renderer();
        let stage = chart_picture(ChartImage::Stage, side, [64, 64], [1, 2, 3]);
        let table = r
            .publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
            .unwrap();
        let bundle = std::sync::Arc::clone(r.installed.as_ref().unwrap().bundle());
        let levels = crate::decl::page_levels(bundle.atlas_pages());
        let pages = AtlasPages {
            side: bundle.side(),
            pages: &levels,
            text_layer: bundle.text_layer().is_some(),
            chart_layer: true,
        };
        r.install_atlas(&pages, bundle.clips().clone()).unwrap();
        assert!(!table.drawable(r.chart_key()), "another generation's array");
        assert_eq!(r.valid_chart(), None);
        let again = r
            .publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
            .unwrap();
        assert!(again.drawable(r.chart_key()));
    }

    #[test]
    fn a_frame_built_before_an_atlas_upload_is_never_submitted() {
        use crate::test_common::{GAUGES, attempt, context, input, view};
        use skin_model::chart_image::ChartImage;
        let (mut r, _dir, side) = chart_renderer();
        let stage = chart_picture(ChartImage::Stage, side, [64, 64], [1, 2, 3]);
        r.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
            .unwrap();
        let chart = bms_model::ChartBuilder::new(120_000).build().unwrap();
        let ctx = context(&GAUGES, false);
        let bundle = std::sync::Arc::clone(r.installed.as_ref().unwrap().bundle());
        let token = r.stage(&bundle, &attempt(&r, &chart, &ctx), 2).unwrap();
        r.commit(token).unwrap();
        let v = view(0, 0);
        let f = input(&v, bms_model::TimeUs(0), bms_model::TimeUs(0), &[]);
        r.build(&f).unwrap();
        let levels = crate::decl::page_levels(bundle.atlas_pages());
        let pages = AtlasPages {
            side: bundle.side(),
            pages: &levels,
            text_layer: bundle.text_layer().is_some(),
            chart_layer: true,
        };
        r.install_atlas(&pages, bundle.clips().clone()).unwrap();
        let timing = r.submit().unwrap();
        assert_eq!(timing.sprites, 0, "the frame built at the old generation");
        r.build(&f).unwrap();
        assert!(r.submit().unwrap().sprites > 0);
    }

    fn read_layer(r: &Renderer, z: u32, k: u32) -> Vec<u8> {
        let device = r.gpu.device();
        let side = r.atlas.side() >> k;
        let row = side * 4;
        let padded =
            row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("text layer"),
            size: u64::from(padded * side),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: r.atlas.texture(),
                mip_level: k,
                origin: wgpu::Origin3d { x: 0, y: 0, z },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(side),
                },
            },
            super::extent(side, side),
        );
        r.gpu.queue().submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |m| m.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = slice.get_mapped_range().unwrap();
        let mut out = Vec::with_capacity((row * side) as usize);
        for y in 0..side as usize {
            let start = y * padded as usize;
            out.extend_from_slice(&data[start..start + row as usize]);
        }
        out
    }

    static SEEN: std::sync::Mutex<Vec<(super::text_upload::Step, usize, i64, bool)>> =
        std::sync::Mutex::new(Vec::new());
    /// Set by the queue's callback, which runs only while the device is polled.
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    fn observe(gpu: &crate::Gpu, cache: &super::TextCache, step: super::text_upload::Step) {
        use std::sync::atomic::Ordering;
        if step == super::text_upload::Step::Submitted {
            DONE.store(false, Ordering::SeqCst);
            gpu.queue()
                .on_submitted_work_done(|| DONE.store(true, Ordering::SeqCst));
        }
        SEEN.lock().unwrap().push((
            step,
            cache.unpublished(),
            cache.free(),
            DONE.load(Ordering::SeqCst),
        ));
    }

    #[test]
    fn upload_ordered_before_return() {
        use super::text_upload::Step::{
            Published, RolledBack, StageReturned, Submitted, WaitReturned, Written,
        };
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, b, _) = sized_bundle(&r, 1);
        crate::test_common::install(&mut r, &b, 1);
        let free = r.text_cache.free();
        r.text_hooks.observe = Some(observe);
        r.text_hooks.steps.clear();
        r.text_hooks.fault_after = Some((1, refuse));
        let e = stage_labels(&mut r, &b, &labels("T", "", ""), 2).unwrap_err();
        assert!(
            matches!(e, RenderError::Atlas(UploadError::Device(_))),
            "{e:?}"
        );
        assert!(e.is_refusal());
        let seen = std::mem::take(&mut *SEEN.lock().unwrap());
        let steps: Vec<_> = seen.iter().map(|s| s.0).collect();
        assert_eq!(
            steps,
            [
                Written,
                Written,
                Written,
                Written,
                Submitted,
                WaitReturned,
                RolledBack
            ]
        );
        for &(step, unpublished, f, done) in &seen[..6] {
            assert_eq!(unpublished, 1, "{step:?}");
            assert!(f < free, "{step:?}: the line's rectangle is taken");
            assert_eq!(done, step == WaitReturned, "{step:?}");
        }
        assert_eq!((seen[6].1, seen[6].2), (0, free), "released after the wait");

        r.text_hooks.fault_after = None;
        r.text_hooks.steps.clear();
        DONE.store(false, std::sync::atomic::Ordering::SeqCst);
        let token = stage_labels(&mut r, &b, &labels("T", "", ""), 3).unwrap();
        r.text_hooks.observe = None;
        let seen = std::mem::take(&mut *SEEN.lock().unwrap());
        assert_eq!(
            r.text_hooks.steps,
            [
                Written,
                Written,
                Written,
                Written,
                Submitted,
                WaitReturned,
                Published,
                StageReturned
            ]
        );
        for &(step, unpublished, f, done) in &seen[..6] {
            assert_eq!(unpublished, 1, "{step:?}");
            assert!(f < free, "{step:?}");
            assert_eq!(done, step == WaitReturned, "{step:?}");
        }
        assert_eq!(seen[6].1, 0, "published");
        assert!(r.text_report().submission.is_some());
        r.commit(token).unwrap();
        let level = read_text_layer(&r, 0);
        let (_, rect, _) = r.text_cache.rects()[0].clone();
        let side = r.atlas.side();
        let at = |x: u32, y: u32| &level[((y * side + x) * 4) as usize..][..4];
        let g = skin_model::GUTTER;
        assert_eq!(at(rect[0] + g, rect[1] + g), [255; 4]);
        assert_eq!(at(rect[0], rect[1]), [0; 4], "the gutter");
    }

    #[test]
    fn a_device_failure_mid_upload_closes_the_cache() {
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, b, _) = sized_bundle(&r, 1);
        crate::test_common::install(&mut r, &b, 1);
        r.text_hooks.wait = Some(RenderError::Poll(wgpu::PollError::Timeout));
        let e = stage_labels(&mut r, &b, &labels("T", "", ""), 2).unwrap_err();
        assert!(matches!(e, RenderError::Poll(_)), "{e:?}");
        assert!(!e.is_refusal());
        use super::text_upload::Step::{Abandoned, WaitReturned};
        assert_eq!(
            r.text_hooks.steps.iter().rev().take(2).collect::<Vec<_>>(),
            [&Abandoned, &WaitReturned]
        );
        assert!(r.text_cache.closed());
        assert!(r.staged().is_none());
        let token = stage_labels(&mut r, &b, &labels("s", "", ""), 3).unwrap();
        assert_eq!(r.text_report().counts.placements, 0);
        assert_eq!(r.text_report().notes, [(0, crate::TextNote::LayerFull)]);
        r.commit(token).unwrap();
    }

    #[test]
    fn a_device_lost_mid_upload_publishes_no_text() {
        use super::text_upload::Step::{Abandoned, Published, WaitReturned};
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, b, _) = sized_bundle(&r, 1);
        crate::test_common::install(&mut r, &b, 1);
        r.text_hooks.fault_after = Some((1, |gpu| gpu.device().destroy()));
        r.text_hooks.steps.clear();
        let e = stage_labels(&mut r, &b, &labels("T", "", ""), 2).unwrap_err();
        assert!(r.gpu.lost());
        assert!(matches!(e, RenderError::DeviceLost), "{e:?}");
        assert_eq!(
            r.text_hooks.steps.iter().rev().take(2).collect::<Vec<_>>(),
            [&Abandoned, &WaitReturned]
        );
        assert!(!r.text_hooks.steps.contains(&Published));
        assert!(r.text_cache.closed());
        assert!(r.staged().is_none());
    }

    #[test]
    fn a_device_lost_before_a_stepped_text_finish_publishes_nothing() {
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, b, _) = sized_bundle(&r, 1);
        crate::test_common::install(&mut r, &b, 1);
        let (free, placed) = (r.text_cache.free(), r.text_cache.len());
        let producer = std::sync::Arc::clone(b.text_producer().unwrap());
        let requests =
            b.skin()
                .text_requests(&labels("T", "", ""), r.target(), &super::Layout::AUTHOR);
        let held = [&r.installed_text, &r.installed_loading];
        let mut up = super::text_upload::TextUpload::begin(
            &mut r.text_cache,
            &mut r.text_scratch,
            producer.as_ref(),
            b.text_scope(),
            &held,
            &requests,
            b.skin().text_slots(),
        );
        let mut open = || false;
        while !up.written() {
            up.write_step(
                &r.gpu,
                &r.atlas,
                &mut r.text_scratch,
                producer.as_ref(),
                &mut open,
                crate::Payload::Staging,
            )
            .unwrap();
        }
        assert!(up.report().submission.is_some());
        assert!(r.text_cache.unpublished() > 0);
        r.gpu.device().destroy();
        let _ = r.gpu.device().poll(wgpu::PollType::wait_indefinitely());
        assert!(r.gpu.lost());
        let e = up.finish(&r.gpu, &mut r.text_cache, &held).unwrap_err();
        assert!(matches!(e, RenderError::DeviceLost), "{e:?}");
        assert_eq!(r.text_cache.unpublished(), 0);
        assert_eq!((r.text_cache.free(), r.text_cache.len()), (free, placed));
    }

    fn lose(r: &Renderer) {
        r.gpu.device().destroy();
        let _ = r.gpu.device().poll(wgpu::PollType::wait_indefinitely());
        assert!(r.gpu.lost());
    }

    fn cached_labels(
        r: &mut Renderer,
        b: &std::sync::Arc<crate::SkinBundle>,
    ) -> Vec<skin_model::TextRequest> {
        let token = stage_labels(r, b, &labels("T", "", ""), 2).unwrap();
        r.commit(token).unwrap();
        b.skin()
            .text_requests(&labels("T", "", ""), r.target(), &super::Layout::AUTHOR)
    }

    #[test]
    fn a_lost_device_with_every_line_cached_prepares_no_text() {
        use super::text_upload::Step::{Abandoned, Published, Submitted};
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, b, _) = sized_bundle(&r, 1);
        crate::test_common::install(&mut r, &b, 1);
        let requests = cached_labels(&mut r, &b);
        lose(&r);
        r.text_hooks.steps.clear();
        #[cfg(feature = "dev-tools")]
        let mut wait_fault = false;
        let prepared = super::text_upload::prepare(
            super::text_upload::Prepare {
                gpu: &r.gpu,
                atlas: &r.atlas,
                cache: &mut r.text_cache,
                scratch: &mut r.text_scratch,
                producer: b.text_producer().unwrap().as_ref(),
                scope: b.text_scope(),
                held: &[&r.installed_text, &r.installed_loading],
                hooks: &mut r.text_hooks,
                #[cfg(feature = "dev-tools")]
                wait_fault: &mut wait_fault,
            },
            &requests,
            b.skin().text_slots(),
        );
        let e = prepared.map(|_| ()).unwrap_err();
        assert!(matches!(e, RenderError::DeviceLost), "{e:?}");
        assert_eq!(r.text_hooks.steps, [Abandoned]);
        assert!(!r.text_hooks.steps.contains(&Submitted));
        assert!(!r.text_hooks.steps.contains(&Published));
        assert!(r.text_cache.closed());
    }

    #[test]
    fn a_lost_device_with_every_line_cached_finishes_no_text() {
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, b, _) = sized_bundle(&r, 1);
        crate::test_common::install(&mut r, &b, 1);
        let requests = cached_labels(&mut r, &b);
        let (free, placed) = (r.text_cache.free(), r.text_cache.len());
        let held = [&r.installed_text, &r.installed_loading];
        let up = super::text_upload::TextUpload::begin(
            &mut r.text_cache,
            &mut r.text_scratch,
            b.text_producer().unwrap().as_ref(),
            b.text_scope(),
            &held,
            &requests,
            b.skin().text_slots(),
        );
        assert!(up.written());
        assert!(up.report().submission.is_none());
        assert_eq!(r.text_cache.unpublished(), 0);
        lose(&r);
        let e = up
            .finish(&r.gpu, &mut r.text_cache, &held)
            .map(|_| ())
            .unwrap_err();
        assert!(matches!(e, RenderError::DeviceLost), "{e:?}");
        assert_eq!((r.text_cache.free(), r.text_cache.len()), (free, placed));
    }

    #[test]
    fn a_device_lost_while_loading_text_finishes_installs_none() {
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, b, _) = sized_bundle(&r, 1);
        crate::test_common::install(&mut r, &b, 1);
        r.enter_loading(1);
        r.prepare_loading_text(1, 1, skin_model::TextSlots::ALL, &labels("L", "", ""));
        assert_eq!(r.loading_text_in_hand(), Some((1, 1)));
        assert!(r.text_cache.unpublished() > 0);
        r.gpu.device().destroy();
        assert!(!r.gpu.lost());
        let e = stage_labels(&mut r, &b, &labels("T", "", ""), 2).unwrap_err();
        assert!(r.gpu.lost());
        assert!(matches!(e, RenderError::DeviceLost), "{e:?}");
        let done = r.loading_report.take().unwrap();
        assert_eq!((done.lifetime, done.revision), (1, 1));
        assert!(
            matches!(
                done.result,
                Err(crate::TextFault::Prepare(RenderError::DeviceLost))
            ),
            "{:?}",
            done.result
        );
        assert_eq!(r.loading_text_in_hand(), None);
    }

    #[test]
    fn a_staged_text_upload_ended_by_a_loss_leaves_no_line_to_hit() {
        use crate::test_common::{GAUGES, context};
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, b, _) = sized_bundle(&r, 1);
        crate::test_common::install(&mut r, &b, 1);
        let (free, placed) = (r.text_cache.free(), r.text_cache.len());
        let chart = bms_model::ChartBuilder::new(120_000).build().unwrap();
        let ctx = context(&GAUGES, false);
        let a = crate::AttemptInput {
            chart: &chart,
            context: &ctx,
            text: &labels("T", "", ""),
            target: r.target(),
        };
        assert_eq!(r.stage_stepped(&b, &a, 2).unwrap(), None);
        let mut looks = 0;
        let up = r.upload_boundary_within(
            std::time::Duration::from_secs(60),
            &mut || {
                looks += 1;
                looks > 2
            },
            None,
        );
        assert_eq!(up.staged, None);
        assert!(r.text_cache.unpublished() > 0, "the upload placed its line");
        lose(&r);
        let up = r.upload_boundary_within(std::time::Duration::from_secs(1), &mut || false, None);
        assert_eq!(up.staged, Some(crate::StagingEnd::Refused(2)));
        assert_eq!(r.text_cache.unpublished(), 0);
        assert_eq!((r.text_cache.free(), r.text_cache.len()), (free, placed));
        let producer = std::sync::Arc::clone(b.text_producer().unwrap());
        let requests =
            b.skin()
                .text_requests(&labels("T", "", ""), r.target(), &super::Layout::AUTHOR);
        let later = super::text_upload::TextUpload::begin(
            &mut r.text_cache,
            &mut r.text_scratch,
            producer.as_ref(),
            b.text_scope(),
            &[],
            &requests,
            b.skin().text_slots(),
        );
        assert_eq!(later.report().counts.hits, 0);
        assert_eq!(later.report().counts.placements, 1);
        later.abort(&mut r.text_cache);
    }

    #[test]
    fn a_failed_wait_for_loading_text_closes_the_cache() {
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, b, _) = sized_bundle(&r, 1);
        crate::test_common::install(&mut r, &b, 1);
        r.enter_loading(1);
        r.prepare_loading_text(1, 1, skin_model::TextSlots::ALL, &labels("T", "", ""));
        assert!(r.text_cache.unpublished() > 0);
        r.text_hooks.wait = Some(RenderError::Poll(wgpu::PollError::Timeout));
        let token = stage_labels(&mut r, &b, &labels("T", "", ""), 2).unwrap();
        let done = r.loading_report.take().unwrap();
        assert!(
            matches!(
                done.result,
                Err(crate::TextFault::Prepare(RenderError::Poll(_)))
            ),
            "{:?}",
            done.result
        );
        assert!(r.text_cache.closed());
        assert_eq!(r.text_cache.unpublished(), 0);
        assert_eq!(r.text_report().counts.hits, 0);
        assert_eq!(r.text_report().notes, [(0, crate::TextNote::LayerFull)]);
        r.commit(token).unwrap();
    }

    #[test]
    fn a_staged_text_upload_on_its_own_array_rolls_back_there() {
        use crate::test_common::{GAUGES, context};
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, a, _) = sized_bundle(&r, 1);
        crate::test_common::install(&mut r, &a, 1);
        let (_other, b, _) = sized_bundle(&r, 1);
        let installed = (r.text_cache.unpublished(), r.text_cache.free());
        let chart = bms_model::ChartBuilder::new(120_000).build().unwrap();
        let ctx = context(&GAUGES, false);
        let input = crate::AttemptInput {
            chart: &chart,
            context: &ctx,
            text: &labels("T", "", ""),
            target: r.target(),
        };
        assert_eq!(r.stage_stepped(&b, &input, 2).unwrap(), None);
        let (_, free) = r.staged_text_cache_state().unwrap();
        for _ in 0..200 {
            if r.upload_state() == crate::UploadState::InFlight {
                assert!(r.wait_step(std::time::Duration::from_secs(10)).unwrap());
            }
            let _ = r.upload_boundary_within(std::time::Duration::ZERO, &mut || false, None);
            if r.staged_text_cache_state().is_none_or(|(n, _)| n > 0) {
                break;
            }
        }
        assert!(
            r.staged_text_cache_state().is_some_and(|(n, _)| n > 0),
            "the upload placed its line on its own array"
        );
        lose(&r);
        let up = r.upload_boundary_within(std::time::Duration::from_secs(1), &mut || false, None);
        assert_eq!(up.staged, Some(crate::StagingEnd::Refused(2)));
        let own: Vec<_> = r
            .retire
            .filled_entries()
            .filter_map(|(_, f)| match &f.array {
                super::retire::Array::Own(res) => {
                    Some((res.text_cache.unpublished(), res.text_cache.free()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(own, [(0, free)]);
        assert_eq!((r.text_cache.unpublished(), r.text_cache.free()), installed);
    }

    #[test]
    fn a_failed_wait_with_nothing_submitted_releases_only_the_placed_line() {
        use std::sync::atomic::Ordering;
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, b, p) = sized_bundle(&r, 1);
        crate::test_common::install(&mut r, &b, 1);
        cached_labels(&mut r, &b);
        let (free, placed) = (r.text_cache.free(), r.text_cache.len());
        r.enter_loading(1);
        r.prepare_loading_text(1, 1, skin_model::TextSlots::ALL, &labels("U", "", ""));
        assert_eq!(r.loading_text_in_hand(), Some((1, 1)));
        assert_eq!(r.text_cache.unpublished(), 1);
        assert_eq!(r.text_cache.len(), placed + 1);
        p.fail_at
            .store(p.rasters.load(Ordering::SeqCst) + 1, Ordering::SeqCst);
        r.text_hooks.wait = Some(RenderError::Poll(wgpu::PollError::Timeout));
        let token = stage_labels(&mut r, &b, &labels("T", "", ""), 3).unwrap();
        assert_eq!(
            p.rasters.load(Ordering::SeqCst),
            p.fail_at.load(Ordering::SeqCst)
        );
        let done = r.loading_report.take().unwrap();
        assert!(
            matches!(
                done.result,
                Err(crate::TextFault::Prepare(RenderError::Poll(_)))
            ),
            "{:?}",
            done.result
        );
        assert!(!r.text_cache.closed());
        assert_eq!(r.text_cache.unpublished(), 0);
        assert_eq!((r.text_cache.free(), r.text_cache.len()), (free, placed));
        assert_eq!(r.text_report().counts.hits, 1);
        assert!(r.text_report().notes.is_empty());
        r.commit(token).unwrap();
    }

    #[test]
    fn repeated_mid_raster_failures() {
        use super::text_upload::Step::{RolledBack, WaitReturned};
        use std::sync::atomic::Ordering;
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, b, p) = sized_bundle(&r, 5);
        crate::test_common::install(&mut r, &b, 1);
        let token = stage_labels(&mut r, &b, &labels("p", "q", "r"), 2).unwrap();
        r.commit(token).unwrap();
        assert!(r.text_report().upload_bytes > 0);
        let (free, placed) = (r.text_cache.free(), r.text_cache.len());
        let before = p.rasters.load(Ordering::SeqCst);
        p.fail_at.store(before + 3, Ordering::SeqCst);
        r.text_hooks.steps.clear();
        let e = stage_labels(&mut r, &b, &labels("a", "b", "c"), 3).unwrap_err();
        assert!(matches!(e, RenderError::Skin(_)), "{e:?}");
        assert_eq!(
            (r.text_report().upload_bytes, r.memory().text_upload),
            (0, 0),
            "an earlier preparation's report"
        );
        assert_eq!(p.rasters.load(Ordering::SeqCst), before + 3);
        assert_eq!(
            r.text_hooks.steps.iter().rev().take(2).collect::<Vec<_>>(),
            [&RolledBack, &WaitReturned]
        );
        assert_eq!((r.text_cache.free(), r.text_cache.len()), (free, placed));

        p.fail_at.store(0, Ordering::SeqCst);
        r.text_hooks.fault_after = Some((2, refuse));
        r.text_hooks.steps.clear();
        let e = stage_labels(&mut r, &b, &labels("a", "b", "c"), 4).unwrap_err();
        assert!(
            matches!(e, RenderError::Atlas(UploadError::Device(_))),
            "{e:?}"
        );
        assert_eq!(
            r.text_hooks.steps.iter().rev().take(2).collect::<Vec<_>>(),
            [&RolledBack, &WaitReturned]
        );
        assert_eq!((r.text_cache.free(), r.text_cache.len()), (free, placed));

        r.text_hooks.fault_after = None;
        let token = stage_labels(&mut r, &b, &labels("a", "b", "c"), 5).unwrap();
        r.commit(token).unwrap();
        assert_eq!(r.text_cache.len(), placed + 3, "the literals hit");
        assert!(r.text_report().notes.is_empty());
    }

    #[test]
    fn shelf_rounding_and_reuse() {
        let mut c = crate::text_cache::TextCache::new(4_096, 2);
        let tall = |req: &skin_model::TextRequest, em: f32, _: crate::LineBounds| {
            crate::LineFit::Fits(crate::LineLayout {
                font: req.font,
                size: [4_080, 1_024],
                ink: [0.0, 0.0, 1.0, 1.0],
                advance: 1.0,
                raster_em: em,
                glyphs: Box::new([]),
            })
        };
        let req = skin_model::TextRequest {
            slot: 0,
            text: "T".to_owned(),
            font: skin_model::FontRef::Default,
            em_px: 100.0,
        };
        let p = c.place(
            std::slice::from_ref(&req),
            crate::LineBounds::for_side(4_096),
            &[],
            0,
            tall,
        );
        assert_eq!(p.new[0].rect[2..], [4_096, 1_088]);

        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, b, _) = sized_bundle(&r, 1);
        crate::test_common::install(&mut r, &b, 1);
        for (request, title) in [(2, "T"), (3, "U")] {
            let token = stage_labels(&mut r, &b, &labels(title, "", ""), request).unwrap();
            r.commit(token).unwrap();
        }
        let rects = r.text_cache.rects();
        let t = rects.iter().find(|(s, ..)| s == "T").unwrap().1;
        let token = stage_labels(&mut r, &b, &labels("s", "", ""), 4).unwrap();
        assert!(r.text_report().counts.evictions >= 1);
        r.commit(token).unwrap();
        let (_, s, size) = r
            .text_cache
            .rects()
            .into_iter()
            .find(|(s, ..)| s == "s")
            .unwrap();
        assert!(
            s[0] >= t[0]
                && s[1] >= t[1]
                && s[0] + s[2] <= t[0] + t[2]
                && s[1] + s[3] <= t[1] + t[3]
        );
        let side = r.atlas.side();
        let g = skin_model::GUTTER;
        for k in 0..4_u32 {
            let level = read_text_layer(&r, k);
            let at = |x: u32, y: u32| level[(((y >> k) * (side >> k) + (x >> k)) * 4) as usize];
            assert_eq!(at(s[0] + s[2] - 1, s[1] + s[3] - 1), 0, "level {k}");
            assert_eq!(at(s[0], s[1]), 0, "level {k}");
            if k == 0 {
                assert_eq!(at(s[0] + g, s[1] + g), 255);
                assert_eq!(at(s[0] + g + size[0], s[1] + g), 0);
            }
        }
    }

    #[test]
    fn an_early_refusal_clears_the_text_report() {
        let mut r = crate::test_common::offscreen(1_920, 1_080);
        let (_dir, a, _) = sized_bundle(&r, 1);
        let token = stage_labels(&mut r, &a, &labels("s", "", ""), 1).unwrap();
        r.commit(token).unwrap();
        assert!(r.text_report().upload_bytes > 0);
        let (_other, b, _) = sized_bundle(&r, 1);
        r.atlas_fault = Some(refuse);
        let e = stage_labels(&mut r, &b, &labels("s", "", ""), 2).unwrap_err();
        r.atlas_fault = None;
        assert!(
            matches!(e, RenderError::Atlas(UploadError::Device(_))),
            "{e:?}"
        );
        assert_eq!(r.text_report().upload_bytes, 0);
        assert_eq!(r.text_report().counts, crate::TextCounts::default());
        assert_eq!(r.memory().text_upload, 0);

        let token = stage_labels(&mut r, &a, &labels("t", "", ""), 3).unwrap();
        r.commit(token).unwrap();
        assert!(r.text_report().upload_bytes > 0);
        let tiny = crate::test_decl::solid_bundle(
            &r,
            &crate::test_decl::Look::left([0, 255, 0, 255]),
            [16, 16],
        );
        let token = r
            .install(skin_model::ScreenKind::Selection, &tiny, 4)
            .unwrap();
        r.commit(token).unwrap();
        let cap = skin_model::MAX_ATLAS_TEXELS;
        r.state_charge(&tiny, crate::SHARED_TEXELS - cap + tiny.atlas_texels());
        let big = crate::test_decl::atlas_cap_bundle(&r, [0, 0, 255, 255]);
        let e = stage_labels(&mut r, &big, &labels("t", "", ""), 5).unwrap_err();
        assert!(matches!(e, RenderError::Admission { .. }), "{e:?}");
        assert_eq!(r.text_report().upload_bytes, 0);
        assert_eq!(r.memory().text_upload, 0);
    }
}
