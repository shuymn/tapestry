#[cfg(test)]
extern crate self as render;
#[cfg(test)]
mod admission_tests;
#[cfg(test)]
mod early_tests;
#[cfg(test)]
#[path = "../tests/font_support/mod.rs"]
mod font_support;
#[cfg(test)]
#[path = "../tests/outline_support/mod.rs"]
mod outline_support;
#[cfg(test)]
mod result_tests;
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod test_common;
#[cfg(test)]
#[path = "../tests/decl_support/mod.rs"]
mod test_decl;
#[cfg(test)]
mod upload_tests;

mod atlas;
mod bga;
mod chart_pool;
mod configure;
mod decision_labels;
mod decl;
mod gpu;
pub mod measure;
mod outline;
mod overlay;
mod pace;
#[cfg(feature = "dev-tools")]
pub mod present_tap;
pub mod presentation;
#[cfg(feature = "dev-tools")]
pub mod probe;
mod projection;
mod renderer;
mod residency;
mod simple;
mod skin;
mod skin_atlas;
mod sprite;
mod staging;
pub mod text;
mod text_cache;
mod text_upload;
mod upload;
mod video;

pub use atlas::{ATLAS_SIZE, GLYPH_H, GLYPH_W, glyph_rows, solid_uv};
pub use bga::{BgaFault, BgaStep};
pub use chart_pool::{POOL_MAX_SLOTS, POOL_MAX_TEXELS, PoolLayout, PoolWriteError};
#[cfg(feature = "dev-tools")]
pub use configure::on_first_configure;
#[cfg(any(test, feature = "dev-tools"))]
pub use configure::refuse_configures;
pub use configure::{configuring, while_configuring};
pub use decision_labels::{
    CoolFrom, DECISION_TEXT_WRITE_BUDGET, DecisionMemory, FillProgress, FillStep, Gen, LABEL_SLOTS,
    LabelBook, LabelContent, LabelJob, LabelKey, LabelOutput, LabelRow, LabelScratch, LabelState,
    LabelStore, LabelWorker, Publish, RowPlan, Settled, StagedLabels, Watch, lock, row_height,
};
pub use decl::{
    AttemptText, BundleError, DeclSkin, Installation, LoadingPresentation, SkinBundle, pages_bytes,
    pages_texels, skin_frame,
};
pub use gpu::{AdapterChoice, Gpu};
pub use outline::{
    DefaultFont, LineBounds, LineFit, LineLayout, MAX_DEFAULT_FONT_BYTES, MAX_LINE_H, MAX_LINE_W,
    MAX_SHAPED_GLYPHS, OutlineError, OutlineText, PlacedGlyph, RASTER_MARGIN, RasterError,
    TextNote, TextResidency,
};
pub use overlay::{OVERLAY_RUNS, OVERLAY_SPRITES};
#[cfg(feature = "dev-tools")]
pub use present_tap::{PresentFrame, PresentStamps, PresentTap, TapError};
pub use projection::{ClipError, ClipTable, MAX_CLIPS, Projection};
#[cfg(any(test, feature = "dev-tools"))]
pub use renderer::UploadTiming;
#[cfg(feature = "dev-tools")]
pub use renderer::take_build_start;
pub use renderer::{
    Admission, ChartOutcome, ChartTarget, ChartUpload, Class, CommitError, CpuParts, Destroyed,
    Destruction, EarlyRoom, FrameOutcome, FrameTiming, GrantProbe, GrantWait, Handoff, HeavyOps,
    LoadingOn, LoadingTextError, LoadingTextKey, MAX_SPRITES, MemoryWitness, PagesBegun, PagesStep,
    Part, PreparedToken, RESULT_STRIP_SPRITES, RETAINED_ATLASES, RETIREMENT_ENTRIES, RenderError,
    Renderer, ResultChartBegin, ResultChartTarget, SHARED_TEXELS, STRIP_SPRITES, Target, TextDone,
    TextFault, VM_TEXELS, letterbox,
};
#[cfg(any(test, feature = "dev-tools"))]
pub use renderer::{DestroyRecord, RECORD_LEN};
#[cfg(feature = "dev-tools")]
pub use residency::fake::Fake as FakeResidency;
pub use residency::{
    Budget, CREATE_BOUND, ResidencyError, ResidencyEvent, ResidencyHolder, ResidencyLine,
    TimeoutPhase, timeout,
};
pub use simple::{
    RESULT_CELL_COLUMN, RESULT_GAUGE_ROW, SimpleSkin, layout, result_graphs, result_screen,
    text_screen,
};
pub use skin::{AttemptInput, FrameInput, LoadingFrame, PlaySkin, SkinError, cover_settings};
pub use skin_atlas::{AtlasPages, PageLevels, RESERVED_LAYERS, UploadError, atlas_limits};
pub use sprite::{
    Blend, FLAG_BASE, FLAG_BGA, FLAG_KEY, FLAG_NEAREST, FLAG_POOL, Instance, Run, Sprite,
    SpriteBatch,
};
pub use staging::{Scissor, Staging};
pub use text_cache::{MAX_ALIASES, MAX_ROUNDS, MAX_TEXT_ENTRIES, TextCounts};
pub use text_upload::{MAX_RECT_H, MAX_RECT_W, MAX_TEXT_MASK_BYTES, TextReport, text_upload_bound};
#[cfg(feature = "dev-tools")]
pub use upload::TextCount;
pub use upload::{
    ChartBands, Payload, Refused, StagingEnd, UPLOAD_STEP, UPLOAD_TIME_SLICE, UPLOAD_WRITE,
    UploadGate, UploadState, Uploaded,
};
pub use video::{
    FLAG_VIDEO, FLAG_VIDEO_BT601, FLAG_VIDEO_CHROMA_DOWN, FLAG_VIDEO_CHROMA_LEFT,
    FLAG_VIDEO_CHROMA_UP, FLAG_VIDEO_FULL, MAX_MOVIES as VIDEO_MAX_MOVIES, VIDEO_UV, chroma_flags,
};
#[cfg(feature = "dev-tools")]
pub use wgpu::{AdapterInfo, DeviceType};
