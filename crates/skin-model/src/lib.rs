#![forbid(unsafe_code)]
#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

mod atlas;
pub mod bga;
mod canvas;
pub mod chart_image;
mod decision;
#[cfg(any(test, feature = "dev-tools"))]
pub mod dev;
mod expr;
mod image;
mod layout;
pub mod media;
pub mod movie;
#[cfg(feature = "dev-tools")]
mod observation;
pub mod output;
mod pixmap;
mod place;
mod play;
mod pointer;
pub mod present;
mod quad;
mod result;
mod schema;
mod screen;
mod select;
mod selection;
mod skin;
mod slot;
mod track;
mod widget;

pub use atlas::uv::{FrameUv, UvTable};
pub use atlas::{
    ALIGN, ATLAS_TABLE_BYTES, Atlas, AtlasError, AtlasId, AtlasLimits, AtlasPlan, CELL_TABLE_BYTES,
    FILE_TABLE_BYTES, GUTTER, KeptLayers, MAX_ATLAS_TEXELS, MAX_PAGE_SIDE, MAX_PAGES,
    MIN_PAGE_SIDE, MIN_TEXT_SIDE, MIP_LEVELS, PAGE_SIDE_STEP, PackedPages, Page, Variant,
    cell_fits_page, downsample_rgba,
};
#[cfg(feature = "dev-tools")]
pub use atlas::{NotHeldWhy, PlanShape};
pub use canvas::{Canvas, Fit, MAX_CANVAS};
pub use decision::schema::{DECISION, timer as decision_timer};
pub use decision::{
    DecisionError, DecisionFrame, DecisionLabels, DecisionScreen, DecisionStrings, DecisionTimers,
    DecisionTiming, MAX_DECISION_PHASE,
};
#[cfg(feature = "dev-tools")]
pub use expr::evaluations;
pub use expr::{
    CompileError, ErrorKind, MAX_ELAPSED_MS, MAX_NAME_BYTES, MAX_NESTING, MAX_OPS, MAX_SKIN_OPS,
    MAX_SOURCE_BYTES, MAX_STACK, OptionDef, Program, Scope, SkinOps, Span, State, TIMER_OFF,
    compile,
};
#[cfg(feature = "dev-tools")]
pub use image::builder::ByteCharge;
pub use image::builder::{
    AdmitError, BitmapFontError, Charge, FntAdmitError, FntFileError, FntLimit, FontAdmitError,
    MAX_BITMAP_FONTS, MAX_FALLBACKS, Refused, SheetBuilder,
};
pub use image::fnt::{
    FntError, FntErrorKind, FntFile, FntGlyph, FntKerning, FntLimits, MAX_FNT_BYTES, MAX_FNT_PAGES,
    MAX_FNT_VALUE, MAX_FONT_GLYPHS, MAX_FONT_KERNINGS, MAX_SHEET_GLYPHS, MAX_SHEET_KERNINGS,
};
pub use image::font::{
    FontDef, FontError, FontReader, MAX_FONT_BYTES, MAX_FONTS, MAX_TOTAL_FONT_BYTES,
};
pub use image::path::{Entry, FileId, Listing, MAX_LINK_HOPS, Root, RootError};
#[cfg(feature = "dev-tools")]
pub use image::source::SourceCounts;
pub use image::source::{CacheBounds, CacheUsage, FileSource, ResourceCache};
pub use image::{
    CimError, CycleDef, FileAt, FileDef, GRID_CELL, HEADER_BYTES, ImageDef, ImageError,
    MAX_FILE_BYTES, MAX_FILES, MAX_IMAGE_FRAMES, MAX_IMAGE_TEXELS, MAX_IMAGES, MAX_PATH_BYTES,
    MAX_SIDE, MAX_SKIN_FRAMES, MAX_STREAMED_TEXELS, MAX_TOTAL_FILE_BYTES, MAX_TOTAL_TEXELS, Sheet,
    SolidImageDef, TexelCap, Unbanded,
};
pub use layout::{
    Adjust, Anchor, Controls, LANE_WIDTH_PCT, Layout, LayoutError, MAX_INSET, MAX_OFFSET, Region,
    RegionDef, SCALE_PCT,
};
#[cfg(feature = "dev-tools")]
pub use observation::{
    DisplayList, ElementObservation, ListedElement, ListedQuad, Outcome, QuadSource,
};
pub use pixmap::Rgba8;
pub use place::{
    Affine, AngleFollow, Bind, Fill, Follow, MIN_VISIBLE, Native, Place, Placement,
    RegionPlacement, TURNTABLE_UNITS_PER_DEGREE,
};
pub use play::loading::{
    Loading, LoadingField, LoadingFrame, LoadingGauge, LoadingReadouts, LoadingScore, LoadingTimer,
    loading_field, loading_rate, loading_timer,
};
pub use play::playhead::ExactPlayhead;
pub use play::schema::{
    COVER_PERMILLE, DIFFICULTY_MAX, FIX_HISPEED_MAX, FPS_MAX, GAUGE_KIND_ENUM, GAUGE_PERMILLE,
    GREEN_MAX, Grade, JUDGE_CLASS_MAX, LANE_OPTION_MAX, LaneTimer, MAX_COUNT, PLAY, PROGRESS_FULL,
    RANK_TWENTY_SEVENTHS, RATE_BASIS_POINTS, READOUT_MAX, YEAR_MAX, field, lane_timer, timer,
};
pub use play::timers::native_values;
#[cfg(feature = "dev-tools")]
pub use play::timers::score_fields;
pub use play::{
    AppReadouts, Attempt, BpmRange, BuildError, ChartMetadata, CoverSettings, DurationRatio,
    FrameReadouts, GaugeDesc, LoadState, LocalTime, NativeReadouts, NativeValues, OFFSET_SLOTS,
    Offsets, Play, PlayContext, PlayScore, PrepareError, RoundedDuration, ScoreBasis, SkinFrame,
    attempt_targets, chart_notes,
};
pub use pointer::{
    ActionDef, Button, ClickType, HoverRect, MAX_SEARCH_BOXES, PointerDef, PointerError,
    PointerHit, PressHit, RowRef, RowRefKind, SearchBoxes,
};
pub use quad::{Blend, ClipId, ClipRect, Filter, MovieSampling, Quad, QuadBatch, Run, RunKey};
pub use result::schema::{
    CLEAR_MAX, GRADE_MAX, HIDDEN, RESULT, SLOT_EMPTY, SLOT_HELD, SLOT_SAVED,
    VALUE_MAX as RESULT_VALUE_MAX, field as result_field, timer as result_timer,
};
pub use result::view::{
    BestFigures, BestRate, BestView, DEVIATION_SLOTS, GRAPH_COLUMNS, GaugeColumn, GaugeHistory,
    ImageFacts, MAX_TIMELINE_BINS, ResultBpm, ResultChart, ResultLabels, ResultNumber, ResultRate,
    ResultScore, ResultStatus, ResultView, TIMELINE_CHANNELS, Timelines, TimelinesError,
    TimingStats, Unavailable,
};
pub use result::{
    MAX_RESULT_OUTRO, ResultError, ResultFields, ResultFrame, ResultScreen, ResultTimers,
    ResultTiming,
};
pub use schema::{EnumDef, EnumId, Export, Field, FieldTy, Schema, SchemaError, TimerDef, Ty};
pub use screen::ScreenKind;
pub use select::schema::{SELECTION, VALUE_MAX as SELECTION_VALUE_MAX};
pub use select::schema::{field as selection_field, timer as selection_timer};
pub use select::{Selection, SelectionError, SelectionFrame, SelectionTimers};
pub use selection::{
    BestPlay, ChartGraphs, ChartLabels, FolderId, GaugeShift, MAX_VISIBLE_ROWS, OwnLamp,
    PlayerTotals, Ratio, RowFeatures, RowKey, RowKind, RowScore, RowView, SelectedBest,
    SelectedChart, SelectedInfo, SelectionBga, SelectionLabels, SelectionOrder, SelectionPlace,
    SelectionSettings, SelectionView, ShiftFloor, SpeedReference, SpeedView, VolumeReading,
};
pub use skin::{
    DecisionDefs, ElementDef, LoadError, MAX_COORD, MAX_ELEMENTS, MAX_SKIN_KEYS, MAX_WHEN_TIMERS,
    MAX_WIDGET_QUADS, PlayDefs, PlayEnding, ResultDefs, SelectionDefs, SelectionRequests, Skin,
    SkinDef, Source, TimerRef, VisualizerError, WidgetDefs,
};
pub use track::{
    Ease, End, KeyDef, MAX_GEOMETRY, MAX_KEY_US, MAX_TRACK_KEYS, Prop, Sample, Track, TrackError,
};
pub use widget::bar::{BarGroupDef, BarGroupError, BarLine, MAX_BAR_GROUPS};
pub use widget::bpm_graph::{
    BpmColors, BpmGraphDef, MAX_BPM_COLUMNS, MAX_BPM_LINE_WIDTH, RUNS_PER_COLUMN, bpm_columns,
};
pub use widget::cover_paint::{
    CoverImage, CoverMotion, CoverPaintDef, CoverPaintError, CoverTrim, MAX_RANGE_DENOMINATOR,
    MAX_SLIDE, Slider, SliderRate,
};
pub use widget::digits::{
    Align, DigitOffset, DigitsDef, GlyphSet, I32_DIGITS, MAX_CELLS, MAX_DIGIT_OFFSETS, NumberDef,
    NumberError, Pad,
};
pub use widget::gauge::{
    GaugeDef, GaugeError, GaugeLook, GaugePart, GaugeParts, MAX_SEGMENTS, Motion,
};
pub use widget::gauge_graph::{GaugeGraphColors, GaugeGraphDef};
pub use widget::glyphs::BitmapLines;
pub use widget::hit_error::{EmaMode, HitErrorDef, MAX_HIT_ERROR_WIDTH, MAX_HIT_ERROR_WINDOW};
pub use widget::image_choice::{
    ImageChoiceDef, ImageChoiceError, ImageChoicePart, ImageSpan, MAX_IMAGE_CHOICE_REFS, PastTable,
};
pub use widget::judge::{Attach, ComboPart, GradePart, JudgeDef, JudgeError, JudgePart, JudgeSlot};
pub use widget::judge_graph::{CHIP_GRID_CELLS, GraphFit, JudgeGraphDef, JudgeGraphKind};
pub use widget::lanes::{
    AREA_COLORS, HcnParts, JudgeArea, LANE_QUADS, LANE_RESERVED, LANE_VISITS, LaneAssist, LanePart,
    LaneParts, LaneStyle, LaneView, LanesDef, LanesError, MARK_DIM, NoteOrder, Side, SourceLanes,
    guide_positions,
};
pub use widget::ratio_bar::{
    RatioBarDef, RatioBarError, RatioForm, RatioSource, SLIDER_STEPS, ScoreRate, SliderCommand,
    SliderDirection,
};
pub use widget::scroll::{Gain, Scale};
pub use widget::song_list::{
    ImagePartDef, LEVEL_STYLES, LampKey, LevelDef, MAX_PLACEMENTS, PartDef, PlacementDef, RowLabel,
    RowStyle, RowTextDef, SongListDef, SongListError,
};
pub use widget::text::{
    ChartText, FontRef, MAX_TARGET_NAME_CHARS, MAX_TEXT_BYTES, MAX_TEXT_ELEMENTS, MAX_TEXT_EM,
    MAX_TEXT_EM_PX, Overflow, SelectionText, TARGET_NEIGHBOURS, TargetName, TargetNames, TextDef,
    TextError, TextField, TextImage, TextRequest, TextSlots, TextTable, TextTableError, TextValue,
};
pub use widget::timing_graph::TimingGraphDef;
pub use widget::timing_vis::{MAX_JUDGE_WIDTH, TimingVisualizerDef};
