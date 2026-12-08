#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::atomic::{AtomicU64, Ordering};

use bms_model::{Chart, LANE_COUNT, TimeUs};
use eval::{GaugeState, NoteFacts};

use crate::AppReadouts;
use crate::atlas::uv::{Cycle, UvTable};
use crate::atlas::{Atlas, AtlasError, AtlasLimits, KeptLayers, MIN_TEXT_SIDE, Variant};
use crate::bga::BgaStretch;
use crate::canvas::{Canvas, Fit, MAX_CANVAS, f32_of};
use crate::chart_image::{ChartCells, ChartImage, ChartStretch, ChartTable, Slot};
use crate::decision::schema::timer as decision_timer;
use crate::decision::{
    DecisionError, DecisionFrame, DecisionLabels, DecisionScreen, DecisionStrings,
};
use crate::expr::State;
use crate::expr::{CompileError, Program, SkinOps};
use crate::image::Sheet;
use crate::layout::{Controls, Layout, Region, RegionDef};
use crate::place::{
    Affine, AngleFollow, Bind, Bounds, Fill, Follow, Native, Place, Placement, Regions, union,
};
use crate::play::loading::{CHOSEN_SCORE, Loading, LoadingFrame, LoadingGauge, Need, loading_rate};
use crate::play::schema::timer::BUILTIN;
use crate::play::schema::{Grade, field};
use crate::play::timers::elapsed_us;
use crate::play::{BuildError, Play, PlayContext, PrepareError, SkinFrame};
use crate::pointer::{
    self, ActionDef, Button, HoverRect, PointerDef, PointerError, PressHit, SearchBounds, Target,
};
use crate::present::{OutTy, Present, PresentDef, PresentError};
use crate::quad::{Blend, ClipId, Filter, QuadBatch, RunKey};
use crate::result::schema::timer as result_timer;
use crate::result::view::{ResultLabels, ResultView};
use crate::result::{ResultError, ResultFrame, ResultScreen, ResultTimers};
use crate::schema::Ty;
use crate::screen::ScreenKind;
use crate::select::schema::timer as selection_timer;
use crate::select::{Selection, SelectionError, SelectionFrame, SelectionTimers};
use crate::selection::{SelectionLabels, SelectionSettings, SelectionView};
use crate::track::{MAX_KEY_US, Sample, Track};
use crate::widget::bar::{BarGroupError, BarScratch, MAX_BAR_GROUPS};
use crate::widget::bpm_graph::{BpmDraw, BpmGraph, BpmGraphDef, bpm_columns};
use crate::widget::cover_paint::{
    CoverImage, CoverMotion, CoverPaint, CoverPaintDef, CoverPaintError, CoverTrim, PaintImage,
    SliderRate, TrimOutcome, range_within,
};
use crate::widget::digits::{Align, Digits, MAX_DIGIT_OFFSETS, Number, NumberDef, NumberError};
use crate::widget::gauge::{Gauge, GaugeDef, GaugeDraw, GaugeError, Shown};
use crate::widget::gauge_graph::{GaugeGraph, GaugeGraphDef, GaugeGraphDraw};
use crate::widget::glyphs;
use crate::widget::glyphs::{BitmapLines, GlyphLine};
use crate::widget::hit_error::{
    HitError, HitErrorDef, HitErrorDraw, MAX_HIT_ERROR_WIDTH, MAX_HIT_ERROR_WINDOW,
};
use crate::widget::image_choice::{
    ChoicePart, ImageChoice, ImageChoiceDef, ImageChoiceError, MAX_IMAGE_CHOICE_REFS,
};
use crate::widget::judge::{
    ComboStrip, GradeImage, Judge, JudgeDef, JudgeDraw, JudgeError, JudgePart, JudgeSlot,
};
use crate::widget::judge_graph::{GraphData, GraphDraw, JudgeGraph, JudgeGraphDef, JudgeGraphKind};
use crate::widget::lanes::LaneView;
use crate::widget::lanes::{Draw, LANE_QUADS, LANE_RESERVED, Lanes, LanesDef, LanesError, Side};
use crate::widget::ratio_bar::{
    self, Hit, RatioBar, RatioBarDef, RatioBarError, RatioForm, RatioSource, SliderCommand,
    SliderDirection,
};
use crate::widget::song_list::{
    ImagePartDef, LevelDef, ListDraw, MAX_PLACEMENTS, Part, PartDef, PlacementDef, RowTextDef,
    SongList, SongListDef, SongListError,
};
use crate::widget::text::clean;
use crate::widget::text::{
    self, ChartText, FontRef, MAX_TEXT_ELEMENTS, MAX_TEXT_EM_PX, Overflow, ScreenText,
    SelectionText, TargetName, Text, TextDef, TextError, TextRequest, TextSlots, TextTable,
    TextTableError, TextValue,
};
use crate::widget::timing_graph::{TimingGraph, TimingGraphDef, TimingGraphDraw};
use crate::widget::timing_vis::{
    MAX_JUDGE_WIDTH, TimingDraw, TimingVisualizer, TimingVisualizerDef,
};
use crate::widget::{Brush, Frame, ImageRef, Starts, sample};

pub const MAX_ELEMENTS: usize = 16_384;
pub const MAX_WHEN_TIMERS: usize = 1_024;
pub const MAX_SKIN_KEYS: usize = 65_536;
pub const MAX_COORD: i32 = 1 << 20;
pub const MAX_WIDGET_QUADS: u32 = 32_768;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Image(u32),
    Lanes,
    Number(u32),
    Gauge(u32),
    Judge(u32),
    Text(u32),
    ImageChoice(u32),
    CoverPaint(u32),
    SongList,
    RatioBar(u32),
    JudgeGraph(u32),
    GaugeGraph(u32),
    TimingGraph(u32),
    BpmGraph(u32),
    TimingVisualizer(u32),
    HitErrorVisualizer(u32),
    ChartImage {
        which: ChartImage,
        filter: Filter,
        stretch: ChartStretch,
    },
    Bga {
        stretch: BgaStretch,
    },
    Movie {
        slot: u8,
        stretch: BgaStretch,
    },
}

#[derive(Clone, Debug, Default)]
pub struct ResultDefs {
    pub judge_graphs: Vec<JudgeGraphDef>,
    pub timing: crate::result::ResultTiming,
    pub gauge_graphs: Vec<GaugeGraphDef>,
    pub timing_graphs: Vec<TimingGraphDef>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DecisionDefs {
    pub timing: crate::decision::DecisionTiming,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayEnding {
    pub finish_margin: TimeUs,
    pub fadeout: TimeUs,
}

#[derive(Clone, Debug, Default)]
pub struct PlayDefs {
    pub ratio_bars: Vec<RatioBarDef>,
    pub judge_graphs: Vec<JudgeGraphDef>,
    pub bpm_graphs: Vec<BpmGraphDef>,
    pub timing_visualizers: Vec<TimingVisualizerDef>,
    pub hit_errors: Vec<HitErrorDef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VisualizerError {
    #[error("its image does not exist")]
    UnknownImage,
    #[error("its line width is outside its range")]
    LineWidth,
    #[error("its judge width is not 1 to {MAX_JUDGE_WIDTH} ms")]
    JudgeWidth,
    #[error("its width is outside its range")]
    Width,
    #[error("its window is not 1 to {MAX_HIT_ERROR_WINDOW} lines")]
    Window,
    #[error("its average's weight is not finite")]
    Alpha,
}

#[derive(Clone, Debug, Default)]
pub struct SelectionDefs {
    pub song_list: Option<SongListDef>,
    pub ratio_bars: Vec<RatioBarDef>,
    pub judge_graphs: Vec<JudgeGraphDef>,
    pub bpm_graphs: Vec<BpmGraphDef>,
    pub pointer: Vec<PointerDef>,
}

#[derive(Clone, Debug, Default)]
pub struct WidgetDefs {
    pub numbers: Vec<NumberDef>,
    pub gauges: Vec<GaugeDef>,
    pub judges: Vec<JudgeDef>,
    pub texts: Vec<TextDef>,
    pub image_choices: Vec<ImageChoiceDef>,
    pub cover_paints: Vec<CoverPaintDef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerRef {
    Builtin(u16),
    When(u16),
    Output(u16),
}

#[derive(Clone, Debug)]
pub struct ElementDef {
    pub source: Source,
    pub track: Track,
    pub timer: TimerRef,
    pub visible: Option<Program>,
    pub blend: Blend,
    pub clip: Option<ClipId>,
    pub place: Place,
}

#[derive(Clone, Debug)]
pub struct SkinDef {
    pub fit: Fit,
    pub regions: [RegionDef; Region::COUNT],
    pub whens: Vec<Program>,
    pub sheet: Sheet,
    pub lanes: Option<LanesDef>,
    pub elements: Vec<ElementDef>,
    pub widgets: WidgetDefs,
    pub bomb_up_to: Option<Grade>,
    pub close: Option<TimeUs>,
    pub loadend: Option<TimeUs>,
    pub present: Option<PresentDef>,
}

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("the skin has {n} elements, more than {MAX_ELEMENTS}")]
    TooManyElements { n: usize },
    #[error("the skin has {n} `when` timers, more than {MAX_WHEN_TIMERS}")]
    TooManyWhenTimers { n: usize },
    #[error("the skin's tracks have {n} keys, more than {MAX_SKIN_KEYS}")]
    TooManyKeys { n: usize },
    #[error("`when` timer {when}'s condition is not a bool")]
    WhenNotBool { when: usize },
    #[error("element {element}'s visibility is not a bool")]
    VisibleNotBool { element: usize },
    #[error("element {element}'s timer does not exist")]
    UnknownTimer { element: usize },
    #[error("element {element}'s track on a program timer loops or ends at or past 4 h")]
    ProgramTimerTrack { element: usize },
    #[error("element {element}'s image does not exist")]
    UnknownImage { element: usize },
    #[error("image {image}'s cycle timer does not exist")]
    UnknownImageTimer { image: usize },
    #[error("element {element} is outside `screen` in a fixed-canvas skin")]
    RegionInFixed { element: usize },
    #[error("element {element} fills the canvas outside `screen`")]
    FillOutsideScreen { element: usize },
    #[error("element {element}'s keys leave ±{MAX_COORD}")]
    Coordinates { element: usize },
    #[error(
        "element {element} follows the covers, which only an image, a number, a gauge, a text or a \
         cover paint may, and a moving cover's paint not the lift nor HIDDEN+'s paint HIDDEN+"
    )]
    UnsupportedFollow { element: usize },
    #[error("element {element}'s widget track moves, sizes or rotates it")]
    WidgetGeometry { element: usize },
    #[error("the skin draws the lanes twice")]
    LanesTwice,
    #[error("the lanes are outside `playfield` (`screen` in a fixed-canvas skin)")]
    LanesRegion,
    #[error("element {element} is bound to lanes outside its region")]
    Unbound { element: usize },
    #[error("the skin's lanes")]
    Lanes(#[source] LanesError),
    #[error("the skin's expressions")]
    Ops(#[source] CompileError),
    #[error("a widget table has {n} widgets, more than {MAX_ELEMENTS}")]
    TooManyWidgets { n: usize },
    #[error("the skin has {n} text elements, more than {MAX_TEXT_ELEMENTS}")]
    TooManyTexts { n: usize },
    #[error("element {element}'s widget does not exist")]
    UnknownWidget { element: usize },
    #[error("the widgets can push {n} quads a frame, more than {MAX_WIDGET_QUADS}")]
    TooManyWidgetQuads { n: u64 },
    #[error("the skin's presentation program")]
    Present(#[source] PresentError),
    #[error("a presentation program outside a play skin")]
    PresentKind,
    #[error(
        "an expression reads a presentation output the program lacks, at another type, or in a          `when` timer"
    )]
    OutputRead,
    #[error(
        "cover paint {paint}'s slider reads a presentation output that is no float, or one another slider reads"
    )]
    SliderOutput { paint: usize },
    #[error("judge element {element} is outside `judge` (`screen` in a fixed-canvas skin)")]
    JudgeRegion { element: usize },
    #[error("element {element}'s number")]
    Number {
        element: usize,
        #[source]
        error: NumberError,
    },
    #[error("element {element}'s gauge")]
    Gauge {
        element: usize,
        #[source]
        error: GaugeError,
    },
    #[error("element {element}'s judge")]
    Judge {
        element: usize,
        #[source]
        error: JudgeError,
    },
    #[error("element {element}'s text")]
    Text {
        element: usize,
        #[source]
        error: TextError,
    },
    #[error("the image choice tables have {n} entries, more than {MAX_IMAGE_CHOICE_REFS}")]
    TooManyImageChoiceRefs { n: usize },
    #[error("the glyph strips have {n} digit offsets, more than {MAX_DIGIT_OFFSETS}")]
    TooManyDigitOffsets { n: usize },
    #[error("image choice table {table}")]
    ImageChoice {
        table: usize,
        #[source]
        error: ImageChoiceError,
    },
    #[error("element {element} chooses its image and names a native size of its own")]
    ChoiceNative { element: usize },
    #[error("cover paint {paint}")]
    CoverPaint {
        paint: usize,
        #[source]
        error: CoverPaintError,
    },
    #[error("element {element}'s trimmed cover paint has a negative width or height")]
    CoverGate { element: usize },
    #[error("element {element} draws what a {kind} skin cannot")]
    SourceKind { element: usize, kind: ScreenKind },
    #[error("the song list")]
    SongList(#[source] SongListError),
    #[error("pointer entry {entry}")]
    Pointer {
        entry: usize,
        #[source]
        error: PointerError,
    },
    #[error("judge graph {graph}'s image does not exist")]
    JudgeGraphImage { graph: usize },
    #[error("graph element {element} names a native size: its graph sizes itself")]
    GraphNative { element: usize },
    #[error("gauge graph {graph}'s image does not exist")]
    GaugeGraphImage { graph: usize },
    #[error("timing distribution {graph}'s image does not exist")]
    TimingGraphImage { graph: usize },
    #[error("BPM graph {graph}")]
    BpmGraph {
        graph: usize,
        #[source]
        error: VisualizerError,
    },
    #[error("timing visualizer {visualizer}")]
    TimingVisualizer {
        visualizer: usize,
        #[source]
        error: VisualizerError,
    },
    #[error("hit-error visualizer {visualizer}")]
    HitErrorVisualizer {
        visualizer: usize,
        #[source]
        error: VisualizerError,
    },
    #[error("ratio bar {bar}")]
    RatioBar {
        bar: usize,
        #[source]
        error: RatioBarError,
    },
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Image(ImageRef),
    Lanes,
    Number(usize),
    Gauge(usize),
    Judge(usize),
    Text(usize, Text),
    ImageChoice(usize),
    CoverPaint(usize),
    SongList,
    RatioBar(usize, Option<usize>),
    JudgeGraph(usize),
    GaugeGraph(usize),
    TimingGraph(usize),
    BpmGraph(usize, usize),
    TimingVisualizer(usize, usize),
    HitError(usize, usize),
    ChartImage(ChartImage, Filter, ChartStretch),
    Bga(BgaStretch),
    Movie(u8, BgaStretch),
}

#[derive(Clone, Copy, Debug)]
enum Press {
    Action(ActionDef),
    Search { index: u8 },
    List { first: u16 },
}

#[derive(Clone, Debug)]
struct Element {
    kind: Kind,
    track: Track,
    slot: usize,
    visible: Option<Program>,
    key: RunKey,
    region: Region,
    pivot: [f32; 2],
    bind: Bind,
    fill: Fill,
    native: Option<Native>,
    follow: Follow,
    angle: AngleFollow,
    loading: Need,
    hover: Option<HoverRect>,
    press: Option<(usize, Press)>,
    pointer_region: Option<Track>,
}

struct Runtime<'a> {
    starts: Starts<'a>,
    state: State<'a>,
    text: &'a TextTable,
    bitmap: &'a [Option<GlyphLine>],
    chart: Option<&'a ChartTable>,
}

struct Scene<'a> {
    now: TimeUs,
    display: TimeUs,
    lanes: LaneView,
    complete: bool,
    hidden_enabled: bool,
    turntable: i32,
    phase: Phase<'a>,
}

#[derive(Clone, Copy)]
enum Phase<'a> {
    Play {
        play: &'a Play,
        notes: &'a NoteFacts,
        gauges: &'a [GaugeState],
        shown: usize,
        offsets: crate::play::Offsets<'a>,
        judgments: Option<&'a [[u32; crate::result::view::TIMELINE_CHANNELS]]>,
    },
    Loading {
        loading: &'a Loading,
        gauge: Option<LoadingGauge>,
        chosen: u8,
        movies: &'a crate::movie::MovieShows,
    },
    Selection {
        sel: &'a Selection,
        pointer: Option<[f32; 2]>,
    },
    Result {
        res: &'a ResultScreen,
    },
    Decision,
}

#[derive(Clone, Debug)]
pub struct Skin {
    elements: Box<[Element]>,
    whens: Box<[Program]>,
    whens_need: Box<[Need]>,
    present: Option<Present>,
    ops: SkinOps,
    sheet: Sheet,
    sheet_id: u64,
    frame_count: usize,
    regions: Regions,
    lanes: Option<Lanes>,
    numbers: Box<[Number]>,
    gauges: Box<[Gauge]>,
    judges: Box<[Judge]>,
    texts: Box<[TextDef]>,
    image_choices: Box<[ImageChoice]>,
    cover_paints: Box<[CoverPaint]>,
    text_slots: u16,
    widget_quads: u32,
    bomb_up_to: Option<Grade>,
    close: Option<TimeUs>,
    loadend: Option<TimeUs>,
    kind: ScreenKind,
    song_list: Option<SongList>,
    ratio_bars: Box<[RatioBar]>,
    judge_graphs: Box<[JudgeGraph]>,
    result_timing: crate::result::ResultTiming,
    decision_timing: crate::decision::DecisionTiming,
    play_ending: PlayEnding,
    gauge_graphs: Box<[GaugeGraph]>,
    timing_graphs: Box<[TimingGraph]>,
    bpm_graphs: Box<[BpmGraph]>,
    timing_visualizers: Box<[TimingVisualizer]>,
    hit_errors: Box<[HitError]>,
    plan: GraphPlan,
    targets: usize,
    row_hits: usize,
    search_boxes: usize,
    outputs: usize,
    id: u64,
    chart_layer_dropped: bool,
    panels_drawn: [bool; 3],
}

fn on_target(canvas: &Canvas, affine: Affine, rect: [f32; 4]) -> [f32; 4] {
    let ([ox, oy], s) = (canvas.origin(), canvas.scale());
    let [x, y, w, h] = affine.rect(rect);
    [ox + x * s, oy + y * s, w * s, h * s]
}

static NEXT_SKIN: AtomicU64 = AtomicU64::new(0);

fn index(i: u32) -> usize {
    usize::try_from(i).unwrap_or(usize::MAX)
}

fn slot_of(timer: TimerRef, whens: usize) -> Option<usize> {
    screen_slot_of(timer, whens, usize::from(BUILTIN))
}

const fn builtin_timers(kind: ScreenKind) -> usize {
    (match kind {
        ScreenKind::Selection => selection_timer::BUILTIN,
        ScreenKind::Result => result_timer::BUILTIN,
        ScreenKind::Decision => decision_timer::BUILTIN,
        ScreenKind::Play => BUILTIN,
    }) as usize
}

fn screen_slot_of(timer: TimerRef, whens: usize, builtin: usize) -> Option<usize> {
    match timer {
        TimerRef::Builtin(s) if usize::from(s) < builtin => Some(usize::from(s)),
        TimerRef::When(i) if usize::from(i) < whens => Some(builtin + usize::from(i)),
        TimerRef::Builtin(_) | TimerRef::When(_) | TimerRef::Output(_) => None,
    }
}

fn element_slot_of(
    (e, element): (&ElementDef, usize),
    def: &SkinDef,
    (whens, builtin): (usize, usize),
    present: Option<&PresentDef>,
) -> Result<usize, LoadError> {
    let TimerRef::Output(k) = e.timer else {
        return screen_slot_of(e.timer, whens, builtin).ok_or(LoadError::UnknownTimer { element });
    };
    let cbs = present.map_or(&[][..], |p| &p.callbacks);
    let k = usize::from(k);
    if cbs.get(k).map(|c| c.conv) != Some(crate::present::Conv::Timer) {
        return Err(LoadError::UnknownTimer { element });
    }
    let rank = cbs
        .iter()
        .take(k)
        .filter(|c| c.conv == crate::present::Conv::Timer)
        .count();
    let entries = choice_of(def, e.source)
        .into_iter()
        .flat_map(|c| c.choices.iter().flatten().filter_map(|p| p.track.as_ref()));
    let gate = match e.source {
        Source::CoverPaint(p) => def
            .widgets
            .cover_paints
            .get(index(p))
            .and_then(|c| c.gate_track.as_ref()),
        _ => None,
    };
    if !std::iter::once(&e.track)
        .chain(entries)
        .chain(gate)
        .all(Track::settles_by_cap)
    {
        return Err(LoadError::ProgramTimerTrack { element });
    }
    Ok(builtin + whens + rank)
}

pub(crate) fn radians(deg: f32) -> f32 {
    let r = f32_of(f64::from(deg).rem_euclid(360.0).to_radians());
    if r < std::f32::consts::TAU { r } else { 0.0 }
}

fn choice_of(def: &SkinDef, source: Source) -> Option<&ImageChoiceDef> {
    let table = match source {
        Source::ImageChoice(i) => i,
        Source::CoverPaint(p) => match def.widgets.cover_paints.get(index(p))?.image {
            CoverImage::Choice(i) => i,
            CoverImage::Image(_) => return None,
        },
        _ => return None,
    };
    def.widgets.image_choices.get(index(table))
}

fn track_outside(t: &Track) -> bool {
    t.rects()
        .any(|r| r.iter().any(|v| !(-MAX_COORD..=MAX_COORD).contains(v)))
}

fn track_moved_outside(t: &Track, up: i64, down: i64) -> bool {
    let max = i64::from(MAX_COORD);
    t.rects().any(|[_, y, ..]| {
        let y = i64::from(y);
        y - up < -max || y + down > max
    })
}

fn track_moved_outside_x(t: &Track, left: i64, right: i64) -> bool {
    let max = i64::from(MAX_COORD);
    t.rects().any(|[x, ..]| {
        let x = i64::from(x);
        x - left < -max || x + right > max
    })
}

fn check_places(def: &SkinDef) -> Result<(), LoadError> {
    let fixed = def.fit == Fit::Fixed;
    let (home, judge_home) = if fixed {
        (Region::Screen, Region::Screen)
    } else {
        (Region::Playfield, Region::Judge)
    };
    for (element, e) in def.elements.iter().enumerate() {
        let p = e.place;
        if fixed && p.region != Region::Screen {
            return Err(LoadError::RegionInFixed { element });
        }
        if p.fill != Fill::None && p.region != Region::Screen {
            return Err(LoadError::FillOutsideScreen { element });
        }
        if track_outside(&e.track) {
            return Err(LoadError::Coordinates { element });
        }
        let widget = matches!(
            e.source,
            Source::Lanes | Source::Judge(_) | Source::SongList
        );
        if widget && !e.track.is_still() {
            return Err(LoadError::WidgetGeometry { element });
        }
        if let Source::Judge(i) = e.source {
            let judge = |error| LoadError::Judge { element, error };
            if p.region != judge_home {
                return Err(LoadError::JudgeRegion { element });
            }
            if p.bind != Bind::None {
                return Err(judge(JudgeError::Bound));
            }
            let def = def.widgets.judges.get(index(i));
            if let Some(slot) = def.and_then(JudgeDef::mistimed_attachment) {
                return Err(judge(JudgeError::AttachmentTiming { slot }));
            }
            if let Some((part, _)) = def
                .into_iter()
                .flat_map(JudgeDef::tracks)
                .find(|(_, t)| track_outside(t))
            {
                return Err(judge(JudgeError::Coordinates { part }));
            }
        }
        if p.native.is_some() && choice_of(def, e.source).is_some() {
            return Err(LoadError::ChoiceNative { element });
        }
        if let Source::Text(_) = e.source {
            let text = |error| LoadError::Text { element, error };
            if p.bind != Bind::None {
                return Err(text(TextError::Bound));
            }
            if p.fill != Fill::None {
                return Err(text(TextError::Fill));
            }
            if e.track.rects().any(|[_, _, w, h]| h <= 0 || w < 0) {
                return Err(text(TextError::Size));
            }
        }
    }
    let mut widgets = def.elements.iter().filter(|e| e.source == Source::Lanes);
    let lanes_in = widgets.next().map(|e| e.place.region);
    if widgets.next().is_some() {
        return Err(LoadError::LanesTwice);
    }
    if lanes_in.is_some_and(|r| r != home) {
        return Err(LoadError::LanesRegion);
    }
    if let Some(element) = def
        .elements
        .iter()
        .position(|e| e.place.bind != Bind::None && lanes_in != Some(e.place.region))
    {
        return Err(LoadError::Unbound { element });
    }
    Ok(())
}

fn check_follows(def: &SkinDef, reach: i64) -> Result<(), LoadError> {
    let moved_out = |t: &Track| track_moved_outside(t, reach, reach);
    for (element, e) in def.elements.iter().enumerate() {
        let follow = e.place.follow;
        if e.place.angle != AngleFollow::None
            && !matches!(
                e.source,
                Source::Image(_)
                    | Source::ImageChoice(_)
                    | Source::Number(_)
                    | Source::Text(_)
                    | Source::ChartImage { .. }
                    | Source::Bga { .. }
                    | Source::Movie { .. }
            )
        {
            return Err(LoadError::UnsupportedFollow { element });
        }
        let paint = match e.source {
            Source::CoverPaint(p) => def.widgets.cover_paints.get(index(p)),
            _ => None,
        };
        let slider = paint.and_then(|p| p.slider);
        let [s_up, s_down, s_left, s_right] = slider.map_or([0; 4], |s| {
            let r = s.range.numerator.div_ceil(s.range.denominator.max(1));
            let r = i64::try_from(r).unwrap_or(i64::MAX);
            match s.direction {
                SliderDirection::Up => [r, 0, 0, 0],
                SliderDirection::Down => [0, r, 0, 0],
                SliderDirection::Left => [0, 0, r, 0],
                SliderDirection::Right => [0, 0, 0, r],
            }
        });
        let motion = paint.map_or(CoverMotion::None, |p| p.motion);
        if motion != CoverMotion::None
            && (follow.lift || (motion == CoverMotion::Hidden && follow.hidden))
        {
            return Err(LoadError::UnsupportedFollow { element });
        }
        if follow != Follow::NONE || slider.is_some() || motion != CoverMotion::None {
            if matches!(e.source, Source::Lanes | Source::Judge(_)) {
                return Err(LoadError::UnsupportedFollow { element });
            }
            let moves = follow != Follow::NONE || motion != CoverMotion::None;
            let follows = if moves { reach } else { 0 };
            let (up, down) = (follows + s_up, follows + s_down);
            let out = |t: &Track| {
                track_moved_outside(t, up, down) || track_moved_outside_x(t, s_left, s_right)
            };
            if out(&e.track)
                || choice_of(def, e.source)
                    .into_iter()
                    .flat_map(ImageChoiceDef::tracks)
                    .chain(paint.and_then(|p| p.gate_track.as_ref()))
                    .any(out)
            {
                return Err(LoadError::Coordinates { element });
            }
        }
        if let Some(CoverTrim::Lift(y)) = paint.map(|p| p.trim)
            && i64::from(y) - reach < -i64::from(MAX_COORD)
        {
            return Err(LoadError::Coordinates { element });
        }
        if let Source::Judge(i) = e.source
            && let Some(part) = def.widgets.judges.get(index(i)).and_then(|j| {
                JudgeSlot::ALL
                    .into_iter()
                    .zip(&j.grades)
                    .find_map(|(s, g)| {
                        let g = g.as_ref().filter(|g| g.follow != Follow::NONE)?;
                        if moved_out(&g.track) {
                            Some(JudgePart::Grade(s))
                        } else if g.attachment.as_ref().is_some_and(moved_out) {
                            Some(JudgePart::Attachment(s))
                        } else {
                            None
                        }
                    })
            })
        {
            let error = JudgeError::Coordinates { part };
            return Err(LoadError::Judge { element, error });
        }
    }
    Ok(())
}

fn check_widget_images(
    element: usize,
    source: Source,
    w: &WidgetDefs,
    frames: &impl Fn(u32) -> Option<u16>,
    [fonts, bitmaps]: [usize; 2],
) -> Result<(), LoadError> {
    match source {
        Source::Number(i) => {
            if let Some(n) = w.numbers.get(index(i)) {
                n.digits
                    .check_image(frames(n.digits.image))
                    .map_err(|error| LoadError::Number { element, error })?;
            }
        }
        Source::Gauge(i) => {
            if let Some((look, part, below, _)) = w
                .gauges
                .get(index(i))
                .into_iter()
                .flat_map(GaugeDef::images)
                .find(|&(.., image)| frames(image).is_none())
            {
                let error = GaugeError::UnknownImage { look, part, below };
                return Err(LoadError::Gauge { element, error });
            }
        }
        Source::Judge(i) => {
            let Some(j) = w.judges.get(index(i)) else {
                return Ok(());
            };
            let judge = |error| LoadError::Judge { element, error };
            for (slot, g) in JudgeSlot::ALL.into_iter().zip(&j.grades) {
                if g.as_ref().is_some_and(|g| frames(g.image).is_none()) {
                    return Err(judge(JudgeError::UnknownImage { slot }));
                }
            }
            for (slot, c) in JudgeSlot::ALL.into_iter().zip(&j.combos) {
                if let Some(c) = c {
                    c.digits
                        .check_image(frames(c.digits.image))
                        .map_err(|error| judge(JudgeError::Combo { slot, error }))?;
                }
            }
        }
        Source::Text(i) => {
            let known = match w.texts.get(index(i)).map(|t| t.font) {
                Some(FontRef::File(f)) => index(f) < fonts,
                Some(FontRef::Bitmap(f)) => index(f) < bitmaps,
                Some(FontRef::Default) | None => true,
            };
            if !known {
                let error = TextError::UnknownFont;
                return Err(LoadError::Text { element, error });
            }
        }
        Source::Image(_)
        | Source::Lanes
        | Source::ImageChoice(_)
        | Source::CoverPaint(_)
        | Source::SongList
        | Source::RatioBar(_)
        | Source::JudgeGraph(_)
        | Source::GaugeGraph(_)
        | Source::TimingGraph(_)
        | Source::BpmGraph(_)
        | Source::TimingVisualizer(_)
        | Source::HitErrorVisualizer(_)
        | Source::ChartImage { .. }
        | Source::Bga { .. }
        | Source::Movie { .. } => {}
    }
    Ok(())
}

fn check_widget_params(element: usize, source: Source, w: &WidgetDefs) -> Result<(), LoadError> {
    match source {
        Source::Number(i) => {
            if let Some(n) = w.numbers.get(index(i)) {
                n.digits
                    .check()
                    .map_err(|error| LoadError::Number { element, error })?;
            }
        }
        Source::Gauge(i) => {
            if let Some(g) = w.gauges.get(index(i)) {
                g.check()
                    .map_err(|error| LoadError::Gauge { element, error })?;
            }
        }
        Source::Judge(i) => {
            let Some(j) = w.judges.get(index(i)) else {
                return Ok(());
            };
            let judge = |error| LoadError::Judge { element, error };
            if j.grades.iter().all(Option::is_none) {
                return Err(judge(JudgeError::Empty));
            }
            for (slot, c) in JudgeSlot::ALL.into_iter().zip(&j.combos) {
                if let Some(c) = c {
                    c.digits
                        .check()
                        .map_err(|error| judge(JudgeError::Combo { slot, error }))?;
                }
            }
        }
        Source::Text(i) => {
            if let Some(TextValue::Literal(l) | TextValue::FieldOr { empty: l, .. }) =
                w.texts.get(index(i)).map(|t| &t.value)
                && !text::literal_ok(l)
            {
                let error = TextError::Literal;
                return Err(LoadError::Text { element, error });
            }
            if let Some(TextValue::Target(t)) = w.texts.get(index(i)).map(|t| &t.value)
                && !t.valid()
            {
                let error = TextError::TargetOffset;
                return Err(LoadError::Text { element, error });
            }
        }
        Source::Image(_)
        | Source::Lanes
        | Source::ImageChoice(_)
        | Source::CoverPaint(_)
        | Source::SongList
        | Source::RatioBar(_)
        | Source::JudgeGraph(_)
        | Source::GaugeGraph(_)
        | Source::TimingGraph(_)
        | Source::BpmGraph(_)
        | Source::TimingVisualizer(_)
        | Source::HitErrorVisualizer(_)
        | Source::ChartImage { .. }
        | Source::Bga { .. }
        | Source::Movie { .. } => {}
    }
    Ok(())
}

fn worst(
    e: &ElementDef,
    w: &WidgetDefs,
    sel: &SelectionDefs,
    res: &ResultDefs,
    play: &PlayDefs,
    on_play: bool,
) -> u32 {
    match e.source {
        Source::BpmGraph(i) => play
            .bpm_graphs
            .get(index(i))
            .map_or(0, |_| BpmGraphDef::quads(bpm_size(e)[0])),
        Source::TimingVisualizer(i) => play
            .timing_visualizers
            .get(index(i))
            .map_or(0, TimingVisualizerDef::quads),
        Source::HitErrorVisualizer(i) => {
            play.hit_errors.get(index(i)).map_or(0, HitErrorDef::quads)
        }
        Source::Image(_)
        | Source::Lanes
        | Source::ImageChoice(_)
        | Source::CoverPaint(_)
        | Source::RatioBar(_)
        | Source::ChartImage { .. } => 0,
        Source::Bga { .. } => 2,
        Source::Movie { .. } => 1,
        Source::SongList => sel.song_list.as_ref().map_or(0, SongListDef::quads),
        Source::Text(i) => w.texts.get(index(i)).map_or(0, TextDef::quads),
        Source::Number(i) => w
            .numbers
            .get(index(i))
            .map_or(0, |n| u32::from(n.digits.cells)),
        Source::Gauge(i) => w.gauges.get(index(i)).map_or(0, GaugeDef::quads),
        Source::Judge(i) => w.judges.get(index(i)).map_or(0, JudgeDef::quads),
        Source::JudgeGraph(i) => res
            .judge_graphs
            .get(index(i))
            .map_or(0, |g| if on_play { g.play_quads() } else { g.quads() }),
        Source::GaugeGraph(i) => res
            .gauge_graphs
            .get(index(i))
            .map_or(0, GaugeGraphDef::quads),
        Source::TimingGraph(i) => res
            .timing_graphs
            .get(index(i))
            .map_or(0, TimingGraphDef::quads),
    }
}

fn bpm_size(e: &ElementDef) -> [u32; 2] {
    e.track
        .rects()
        .next()
        .map_or([0; 2], |[_, _, w, h]| [bpm_columns(w), h.unsigned_abs()])
}

#[derive(Clone, Debug, Default)]
pub(crate) struct GraphPlan {
    pub(crate) notes: bool,
    pub(crate) judgments: bool,
    pub(crate) bpm: Box<[(BpmGraphDef, [u32; 2])]>,
    pub(crate) timing: Box<[TimingVisualizerDef]>,
    pub(crate) hit: Box<[HitErrorDef]>,
}

fn check_play_widgets(play: &PlayDefs, exists: &impl Fn(u32) -> bool) -> Result<(), LoadError> {
    use VisualizerError as V;
    for (graph, g) in play.bpm_graphs.iter().enumerate() {
        let error = if !exists(g.solid) {
            Some(V::UnknownImage)
        } else if !(1..=crate::widget::bpm_graph::MAX_BPM_LINE_WIDTH).contains(&g.line_width) {
            Some(V::LineWidth)
        } else {
            None
        };
        if let Some(error) = error {
            return Err(LoadError::BpmGraph { graph, error });
        }
    }
    let judge = |jw: u32| (1..=MAX_JUDGE_WIDTH).contains(&jw);
    let line = |lw: u32| (1..=4).contains(&lw);
    for (visualizer, v) in play.timing_visualizers.iter().enumerate() {
        let error = if !exists(v.solid) {
            Some(V::UnknownImage)
        } else if !judge(v.judge_width) {
            Some(V::JudgeWidth)
        } else if !line(v.line_width) {
            Some(V::LineWidth)
        } else if v.width == 0 || v.width > MAX_COORD.unsigned_abs() {
            Some(V::Width)
        } else {
            None
        };
        if let Some(error) = error {
            return Err(LoadError::TimingVisualizer { visualizer, error });
        }
    }
    for (visualizer, v) in play.hit_errors.iter().enumerate() {
        let error = if !exists(v.solid) {
            Some(V::UnknownImage)
        } else if !judge(v.judge_width) {
            Some(V::JudgeWidth)
        } else if !line(v.line_width) {
            Some(V::LineWidth)
        } else if !(1..=MAX_HIT_ERROR_WIDTH).contains(&v.width) {
            Some(V::Width)
        } else if !(1..=MAX_HIT_ERROR_WINDOW).contains(&v.window) {
            Some(V::Window)
        } else if !v.alpha.is_finite() {
            Some(V::Alpha)
        } else {
            None
        };
        if let Some(error) = error {
            return Err(LoadError::HitErrorVisualizer { visualizer, error });
        }
    }
    Ok(())
}

fn regions(def: &SkinDef, lanes: Option<&Lanes>, sel: &SelectionDefs) -> Regions {
    let mut out = Regions {
        fit: def.fit,
        defs: def.regions,
        fixed: [None; Region::COUNT],
        authored: [None; Region::COUNT],
        lanes: [None; LANE_COUNT],
        span: None,
        lanes_in: None,
    };
    for e in &def.elements {
        let r = e.place.region.index();
        let b: Option<Bounds> = match e.source {
            Source::Lanes => {
                out.lanes_in = Some(e.place.region);
                let rect = lanes.map(Lanes::rect);
                if let Some(rect) = rect {
                    out.span = Some(union(out.span, rect));
                }
                rect
            }
            Source::Image(_)
            | Source::Gauge(_)
            | Source::Number(_)
            | Source::Judge(_)
            | Source::Text(_)
            | Source::ImageChoice(_)
            | Source::CoverPaint(_)
            | Source::SongList
            | Source::RatioBar(_)
            | Source::JudgeGraph(_)
            | Source::GaugeGraph(_)
            | Source::TimingGraph(_)
            | Source::BpmGraph(_)
            | Source::TimingVisualizer(_)
            | Source::HitErrorVisualizer(_)
            | Source::ChartImage { .. }
            | Source::Bga { .. }
            | Source::Movie { .. } => {
                let b = match e.source {
                    Source::SongList => sel.song_list.as_ref().and_then(|l| {
                        l.placements
                            .iter()
                            .flat_map(|p| p.iter())
                            .filter_map(|p| p.part.track.bounds())
                            .reduce(|a, b| union(Some(a), b))
                    }),
                    Source::Number(i) => def
                        .widgets
                        .numbers
                        .get(index(i))
                        .and_then(|n| n.digits.bounds(&e.track)),
                    Source::Judge(i) => def.widgets.judges.get(index(i)).and_then(JudgeDef::bounds),
                    Source::ImageChoice(_) | Source::CoverPaint(_) => {
                        match choice_of(def, e.source) {
                            Some(c) => choice_bounds(c, &e.track),
                            None => e.track.bounds(),
                        }
                    }
                    Source::Image(_)
                    | Source::Gauge(_)
                    | Source::Text(_)
                    | Source::Lanes
                    | Source::RatioBar(_)
                    | Source::JudgeGraph(_)
                    | Source::GaugeGraph(_)
                    | Source::TimingGraph(_)
                    | Source::BpmGraph(_)
                    | Source::TimingVisualizer(_)
                    | Source::HitErrorVisualizer(_)
                    | Source::ChartImage { .. }
                    | Source::Bga { .. }
                    | Source::Movie { .. } => e.track.bounds(),
                };
                if let Some(b) = b {
                    let slot = match e.place.bind {
                        Bind::None => out.fixed.get_mut(r),
                        Bind::Lane(l) => out.lanes.get_mut(l.index()),
                        Bind::Lanes => Some(&mut out.span),
                    };
                    if let Some(slot) = slot {
                        *slot = Some(union(*slot, b));
                    }
                }
                b
            }
        };
        if let (Some(b), Some(slot)) = (b, out.authored.get_mut(r)) {
            *slot = Some(union(*slot, b));
        }
    }
    out
}

fn choice_bounds(c: &ImageChoiceDef, track: &Track) -> Option<Bounds> {
    let own = c.uses_element_track().then(|| track.bounds()).flatten();
    c.tracks()
        .filter_map(Track::bounds)
        .fold(own, |acc, b| Some(union(acc, b)))
}

fn check_image_choices(
    w: &WidgetDefs,
    frames: &impl Fn(u32) -> Option<u16>,
    whens: usize,
    builtin: usize,
) -> Result<(), LoadError> {
    for (table, d) in w.image_choices.iter().enumerate() {
        let fail = |error| Err(LoadError::ImageChoice { table, error });
        if d.value.ty() != Ty::Int {
            return fail(ImageChoiceError::NotInt);
        }
        if d.choices.is_empty() {
            return fail(ImageChoiceError::Empty);
        }
        for (choice, c) in d.choices.iter().enumerate() {
            let Some(c) = c else {
                continue;
            };
            let Some(n) = frames(c.span.image) else {
                return fail(ImageChoiceError::UnknownImage { choice });
            };
            let end = u32::from(c.span.first) + u32::from(c.span.frames);
            if c.span.frames == 0 || end > u32::from(n) {
                return fail(ImageChoiceError::Span { choice });
            }
            if let Some(cycle) = c.cycle {
                if !(1..=MAX_KEY_US).contains(&cycle.period.0) {
                    return fail(ImageChoiceError::Cycle { choice });
                }
                if screen_slot_of(cycle.timer, whens, builtin).is_none() {
                    return fail(ImageChoiceError::UnknownTimer { choice });
                }
            }
            if c.track.as_ref().is_some_and(track_outside) {
                return fail(ImageChoiceError::Coordinates { choice });
            }
        }
    }
    Ok(())
}

fn check_cover_paints(w: &WidgetDefs, images: usize) -> Result<(), LoadError> {
    let max = i64::from(MAX_COORD);
    for (paint, p) in w.cover_paints.iter().enumerate() {
        let image = match p.image {
            CoverImage::Image(i) if index(i) >= images => Some(CoverPaintError::UnknownImage),
            CoverImage::Choice(i) if index(i) >= w.image_choices.len() => {
                Some(CoverPaintError::UnknownChoice)
            }
            CoverImage::Image(_) | CoverImage::Choice(_) => None,
        };
        let range = p.slider.is_some_and(|s| !range_within(s.range));
        let slider_moves = p.slider.is_some()
            && (p.motion != CoverMotion::None
                || p.trim != CoverTrim::None
                || p.gate_track.is_some());
        let gate = p.gate_track.as_ref();
        let trim = match p.trim {
            CoverTrim::None => 0,
            CoverTrim::Fixed(y) | CoverTrim::Lift(y) => i64::from(y),
        };
        let error = image
            .or(range.then_some(CoverPaintError::Range))
            .or(slider_moves.then_some(CoverPaintError::SliderMotion))
            .or((gate.is_some() && p.trim == CoverTrim::None)
                .then_some(CoverPaintError::GateWithoutTrim))
            .or(gate
                .is_some_and(track_outside)
                .then_some(CoverPaintError::GateCoordinates))
            .or(gate
                .is_some_and(|t| t.rects().any(|[.., w, h]| w < 0 || h < 0))
                .then_some(CoverPaintError::GateSize))
            .or((trim.abs() > max).then_some(CoverPaintError::TrimRange));
        if let Some(error) = error {
            return Err(LoadError::CoverPaint { paint, error });
        }
    }
    Ok(())
}

fn check_cover_gates(def: &SkinDef) -> Result<(), LoadError> {
    let negative = |t: &Track| t.rects().any(|[.., w, h]| w < 0 || h < 0);
    for (element, e) in def.elements.iter().enumerate() {
        let Source::CoverPaint(p) = e.source else {
            continue;
        };
        let Some(p) = def.widgets.cover_paints.get(index(p)) else {
            continue;
        };
        if p.trim == CoverTrim::None || p.gate_track.is_some() {
            continue;
        }
        if negative(&e.track)
            || choice_of(def, e.source)
                .into_iter()
                .flat_map(ImageChoiceDef::tracks)
                .any(negative)
        {
            return Err(LoadError::CoverGate { element });
        }
    }
    Ok(())
}

fn check_bar_groups(
    l: &LanesDef,
    whens: usize,
    region: Option<Region>,
    reach: i64,
) -> Result<(), LoadError> {
    let fail = |group, error| Err(LoadError::Lanes(LanesError::BarGroup { group, error }));
    let groups = &l.bar_groups;
    if let Some(g) = groups
        .iter()
        .position(|g| slot_of(g.timer, whens).is_none())
    {
        return fail(g, BarGroupError::UnknownTimer);
    }
    if let Some(g) = groups
        .iter()
        .position(|g| g.visible.as_ref().is_some_and(|v| v.ty() != Ty::Bool))
    {
        return fail(g, BarGroupError::VisibleNotBool);
    }
    if let Some(g) = groups.iter().position(|g| track_outside(&g.track)) {
        return fail(g, BarGroupError::Coordinates);
    }
    for (g, b) in groups.iter().enumerate() {
        if Some(b.place.region) != region {
            return fail(g, BarGroupError::Region);
        }
        if b.place.fill != Fill::None {
            return fail(g, BarGroupError::Fill);
        }
    }
    if let Some(g) = groups
        .iter()
        .position(|g| g.place.follow != Follow::NONE && track_moved_outside(&g.track, reach, reach))
    {
        return fail(g, BarGroupError::Coordinates);
    }
    Ok(())
}

fn target_text(def: &SkinDef, source: Source) -> Option<TargetName> {
    match source {
        Source::Text(i) => match def.widgets.texts.get(index(i)).map(|t| &t.value) {
            Some(TextValue::Target(t)) => Some(*t),
            _ => None,
        },
        _ => None,
    }
}

fn selection_text(def: &SkinDef, source: Source) -> bool {
    match source {
        Source::Text(i) => def
            .widgets
            .texts
            .get(index(i))
            .is_some_and(|t| matches!(t.value, TextValue::Selection(_))),
        _ => false,
    }
}

fn check_kind(
    def: &SkinDef,
    kind: ScreenKind,
    sel: &SelectionDefs,
    res: &ResultDefs,
) -> Result<(), LoadError> {
    let notes = |i: u32| {
        res.judge_graphs
            .get(index(i))
            .map(|g| g.kind == JudgeGraphKind::Notes)
    };
    let score = |i: u32| sel.ratio_bars.get(index(i)).map(|b| b.source.play());
    for (element, e) in def.elements.iter().enumerate() {
        let ok = match kind {
            ScreenKind::Decision => match e.source {
                Source::Image(_) => true,
                Source::ImageChoice(i) => def
                    .widgets
                    .image_choices
                    .get(index(i))
                    .is_none_or(|c| c.value.constant().is_some()),
                Source::Text(_) => {
                    !selection_text(def, e.source) && target_text(def, e.source).is_none()
                }
                Source::Lanes
                | Source::Number(_)
                | Source::Gauge(_)
                | Source::Judge(_)
                | Source::CoverPaint(_)
                | Source::SongList
                | Source::RatioBar(_)
                | Source::JudgeGraph(_)
                | Source::GaugeGraph(_)
                | Source::TimingGraph(_)
                | Source::BpmGraph(_)
                | Source::TimingVisualizer(_)
                | Source::HitErrorVisualizer(_)
                | Source::ChartImage { .. }
                | Source::Bga { .. }
                | Source::Movie { .. } => false,
            },
            ScreenKind::Selection => match e.source {
                Source::RatioBar(i) => score(i) != Some(true),
                Source::ChartImage { which, .. } => which != ChartImage::Back,
                Source::JudgeGraph(i) => notes(i) == Some(true),
                _ => !matches!(
                    e.source,
                    Source::Lanes
                        | Source::Gauge(_)
                        | Source::Judge(_)
                        | Source::CoverPaint(_)
                        | Source::GaugeGraph(_)
                        | Source::TimingGraph(_)
                        | Source::TimingVisualizer(_)
                        | Source::HitErrorVisualizer(_)
                        | Source::Bga { .. }
                ),
            },
            ScreenKind::Result => match e.source {
                Source::JudgeGraph(i) => notes(i) != Some(true),
                Source::ChartImage { which, .. } => which != ChartImage::Banner,
                _ => {
                    !selection_text(def, e.source)
                        && !matches!(
                            target_text(def, e.source),
                            Some(TargetName::Before(_) | TargetName::After(_))
                        )
                        && !matches!(
                            e.source,
                            Source::Lanes
                                | Source::Gauge(_)
                                | Source::Judge(_)
                                | Source::CoverPaint(_)
                                | Source::SongList
                                | Source::RatioBar(_)
                                | Source::BpmGraph(_)
                                | Source::TimingVisualizer(_)
                                | Source::HitErrorVisualizer(_)
                                | Source::Bga { .. }
                                | Source::Movie { .. }
                        )
                }
            },
            ScreenKind::Play => match e.source {
                Source::RatioBar(i) => score(i) == Some(true),
                Source::JudgeGraph(i) => notes(i).is_some(),
                Source::ChartImage { which, .. } => which != ChartImage::Banner,
                _ => {
                    !selection_text(def, e.source)
                        && target_text(def, e.source).is_none()
                        && !matches!(
                            e.source,
                            Source::SongList | Source::GaugeGraph(_) | Source::TimingGraph(_)
                        )
                }
            },
        };
        if !ok {
            return Err(LoadError::SourceKind { element, kind });
        }
    }
    Ok(())
}

fn check_selection_widgets(
    sel: &SelectionDefs,
    frames: &impl Fn(u32) -> Option<u16>,
    whens: usize,
    builtin: usize,
    sheet: &Sheet,
) -> Result<(), LoadError> {
    if let Some(l) = &sel.song_list {
        let fail = |e| Err(LoadError::SongList(e));
        let n = l.placements.len();
        if n == 0 {
            return fail(SongListError::NoPlacements);
        }
        if n > MAX_PLACEMENTS {
            return fail(SongListError::TooManyPlacements { n });
        }
        if usize::from(l.center) >= n {
            return fail(SongListError::Center { center: l.center });
        }
        if let Some(&slot) = l.clickable.iter().find(|&&c| usize::from(c) >= n) {
            return fail(SongListError::Clickable { slot });
        }
        for p in l.parts() {
            if screen_slot_of(p.timer, whens, builtin).is_none() {
                return fail(SongListError::UnknownTimer);
            }
            if p.visible.as_ref().is_some_and(|v| v.ty() != Ty::Bool) {
                return fail(SongListError::VisibleNotBool);
            }
            if track_outside(&p.track) {
                return fail(SongListError::Coordinates);
            }
        }
        if l.images().any(|i| frames(i).is_none()) {
            return fail(SongListError::UnknownImage);
        }
        let [fonts, bitmaps] = [sheet.font_count(), sheet.bitmap_font_count()];
        for t in l.text.iter().flatten() {
            let known = match t.font {
                FontRef::File(f) => index(f) < fonts,
                FontRef::Bitmap(f) => index(f) < bitmaps,
                FontRef::Default => true,
            };
            if !known {
                return fail(SongListError::UnknownFont);
            }
            if t.part.track.rects().any(|[_, _, w, h]| h <= 0 || w < 0) {
                return fail(SongListError::TextSize);
            }
        }
        for v in l.level.iter().flatten() {
            let level = |e| LoadError::SongList(SongListError::Level(e));
            v.digits
                .check_image(frames(v.digits.image))
                .map_err(level)?;
            v.digits.check().map_err(level)?;
        }
    }
    for (bar, b) in sel.ratio_bars.iter().enumerate() {
        let error = if frames(b.image).is_none() {
            Some(RatioBarError::UnknownImage)
        } else if matches!(b.form, RatioForm::Slider { range, .. } if !range_within(range)) {
            Some(RatioBarError::Range)
        } else {
            None
        };
        if let Some(error) = error {
            return Err(LoadError::RatioBar { bar, error });
        }
    }
    Ok(())
}

fn check_pointer(def: &SkinDef, entries: &[PointerDef]) -> Result<(), LoadError> {
    let mut named = vec![false; def.elements.len()];
    for (entry, p) in entries.iter().enumerate() {
        let fail = |error| Err(LoadError::Pointer { entry, error });
        let i = index(p.element);
        let (Some(e), Some(seen)) = (def.elements.get(i), named.get_mut(i)) else {
            return fail(PointerError::UnknownElement);
        };
        if std::mem::replace(seen, true) {
            return fail(PointerError::Duplicate);
        }
        if p.action.is_some() && !matches!(e.source, Source::Image(_) | Source::ImageChoice(_)) {
            return fail(PointerError::ActionSource);
        }
        let query = match e.source {
            Source::Text(t) => def
                .widgets
                .texts
                .get(index(t))
                .is_some_and(|t| t.value == TextValue::Selection(SelectionText::Query)),
            _ => false,
        };
        if p.search && !query {
            return fail(PointerError::SearchSource);
        }
        if choice_of(def, e.source).is_some_and(|c| {
            c.choices
                .iter()
                .flatten()
                .filter_map(|c| c.track.as_ref())
                .any(|t| !t.same_timing(&e.track))
        }) {
            return fail(PointerError::RegionTiming);
        }
        if p.hover.is_some_and(|h| !pointer::hover_in(h, MAX_COORD))
            || p.region.as_ref().is_some_and(track_outside)
        {
            return fail(PointerError::Coordinates);
        }
        if p.region.as_ref().is_some_and(|r| !r.same_timing(&e.track)) {
            return fail(PointerError::RegionTiming);
        }
    }
    Ok(())
}

fn song_list_of(
    l: SongListDef,
    image: &impl Fn(u32) -> ImageRef,
    slot: &impl Fn(TimerRef) -> usize,
) -> SongList {
    let part = |p: PartDef| {
        let s = slot(p.timer);
        (p, s)
    };
    let picture = |v: ImagePartDef| {
        let (p, s) = part(v.part);
        Part::new(p, s, image(v.image))
    };
    SongList {
        placements: l
            .placements
            .into_iter()
            .map(|arms| {
                arms.map(|a: PlacementDef| {
                    let (p, s) = part(a.part);
                    Part::new(p, s, a.images.map(|i| i.map(image)))
                })
            })
            .collect(),
        center: usize::from(l.center),
        text: l.text.map(|t| {
            t.map(|t: RowTextDef| {
                let (p, s) = part(t.part);
                let bitmap = match t.font {
                    FontRef::Bitmap(f) => Some(f),
                    FontRef::Default | FontRef::File(_) => None,
                };
                let text = Text {
                    slot: 0,
                    align: t.align,
                    overflow: t.overflow,
                    bitmap,
                };
                Part::new(p, s, (text, t.font))
            })
        }),
        level: l.level.map(|v| {
            v.map(|v: LevelDef| {
                let (p, s) = part(v.part);
                Part::new(p, s, Digits::new(v.digits, image))
            })
        }),
        lamp: l.lamp.map(|v| v.map(picture)),
        label: l.label.map(|v| v.map(picture)),
        clickable: l.clickable.into_boxed_slice(),
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelectionRequests {
    pub texts: Vec<TextRequest>,
    pub rows: Vec<TextRequest>,
}

fn draw_ratio(
    b: &RatioBarDef,
    image: ImageRef,
    v: crate::selection::Ratio,
    rect: [f32; 4],
    brush: &Brush,
    at: &Frame<'_>,
    out: &mut QuadBatch,
) {
    let Some(f) = image.frame(at.starts, at.now, at.uvs) else {
        return;
    };
    let fr = ratio_bar::fraction(v);
    match b.form {
        RatioForm::Bar { vertical } => {
            let (r, f) = ratio_bar::cut(vertical, rect, f, fr);
            brush.push(out, r, f, image.filter);
        }
        RatioForm::Slider {
            direction, range, ..
        } => {
            brush.push(
                out,
                ratio_bar::slide(direction, range, rect, fr),
                f,
                image.filter,
            );
        }
    }
}

#[derive(Clone, Copy)]
struct Ratio(u128, u128);

impl Ratio {
    fn mul(self, o: Self) -> Self {
        Self(self.0 * o.0, self.1 * o.1)
    }

    fn gt(self, o: Self) -> bool {
        self.0 * o.1 > o.0 * self.1
    }

    fn max(self, o: Self) -> Self {
        if o.gt(self) { o } else { self }
    }

    fn min(self, o: Self) -> Self {
        if o.gt(self) { self } else { o }
    }

    fn ceil(self, v: u32) -> u32 {
        let n = u128::from(v).saturating_mul(self.0);
        match self.1 {
            0 => u32::MAX,
            d => u32::try_from(n.div_ceil(d)).unwrap_or(u32::MAX),
        }
    }
}

const MAX_CELL_SCALE: Ratio = Ratio(2, 1);

impl Skin {
    pub fn new(def: SkinDef) -> Result<Self, LoadError> {
        Self::new_play(def, PlayDefs::default())
    }

    pub fn new_play(def: SkinDef, widgets: PlayDefs) -> Result<Self, LoadError> {
        let PlayDefs {
            ratio_bars,
            judge_graphs,
            bpm_graphs,
            timing_visualizers,
            hit_errors,
        } = widgets;
        let sel = SelectionDefs {
            song_list: None,
            ratio_bars,
            pointer: Vec::new(),
            ..SelectionDefs::default()
        };
        let res = ResultDefs {
            judge_graphs,
            ..ResultDefs::default()
        };
        let play = PlayDefs {
            bpm_graphs,
            timing_visualizers,
            hit_errors,
            ..PlayDefs::default()
        };
        Self::load(def, ScreenKind::Play, sel, res, play)
    }

    pub fn new_selection(def: SkinDef, mut widgets: SelectionDefs) -> Result<Self, LoadError> {
        let res = ResultDefs {
            judge_graphs: std::mem::take(&mut widgets.judge_graphs),
            ..ResultDefs::default()
        };
        let play = PlayDefs {
            bpm_graphs: std::mem::take(&mut widgets.bpm_graphs),
            ..PlayDefs::default()
        };
        Self::load(def, ScreenKind::Selection, widgets, res, play)
    }

    pub fn new_result(def: SkinDef, widgets: ResultDefs) -> Result<Self, LoadError> {
        Self::load(
            def,
            ScreenKind::Result,
            SelectionDefs::default(),
            widgets,
            PlayDefs::default(),
        )
    }

    pub fn new_decision(def: SkinDef, defs: DecisionDefs) -> Result<Self, LoadError> {
        let mut skin = Self::load(
            def,
            ScreenKind::Decision,
            SelectionDefs::default(),
            ResultDefs::default(),
            PlayDefs::default(),
        )?;
        skin.decision_timing = defs.timing;
        Ok(skin)
    }

    #[expect(clippy::too_many_lines, reason = "one ordered list of checks")]
    fn load(
        mut def: SkinDef,
        kind: ScreenKind,
        sel: SelectionDefs,
        res: ResultDefs,
        play: PlayDefs,
    ) -> Result<Self, LoadError> {
        let present = def.present.take();
        if present.is_some() && kind != ScreenKind::Play {
            return Err(LoadError::PresentKind);
        }
        let builtin = builtin_timers(kind);
        let elements = &def.elements;
        let whens = &def.whens;
        let w = &def.widgets;
        if elements.len() > MAX_ELEMENTS {
            return Err(LoadError::TooManyElements { n: elements.len() });
        }
        if let Some(n) = sel
            .song_list
            .as_ref()
            .map(|l| l.placements.len())
            .filter(|&n| n > MAX_PLACEMENTS)
        {
            return Err(LoadError::SongList(SongListError::TooManyPlacements { n }));
        }
        check_kind(&def, kind, &sel, &res)?;
        if whens.len() > MAX_WHEN_TIMERS {
            return Err(LoadError::TooManyWhenTimers { n: whens.len() });
        }
        for n in [
            w.numbers.len(),
            w.gauges.len(),
            w.judges.len(),
            w.texts.len(),
            w.image_choices.len(),
            w.cover_paints.len(),
            sel.ratio_bars.len(),
            res.judge_graphs.len(),
            res.gauge_graphs.len(),
            res.timing_graphs.len(),
            play.bpm_graphs.len(),
            play.timing_visualizers.len(),
            play.hit_errors.len(),
        ] {
            if n > MAX_ELEMENTS {
                return Err(LoadError::TooManyWidgets { n });
            }
        }
        let groups = def.lanes.as_ref().map_or(0, |l| l.bar_groups.len());
        if groups > MAX_BAR_GROUPS {
            return Err(LoadError::Lanes(LanesError::TooManyBarGroups { n: groups }));
        }
        let n = elements
            .iter()
            .filter(|e| matches!(e.source, Source::Text(_)))
            .count();
        if n > MAX_TEXT_ELEMENTS {
            return Err(LoadError::TooManyTexts { n });
        }
        let refs = w
            .image_choices
            .iter()
            .fold(0_usize, |n, c| n.saturating_add(c.choices.len()));
        if refs > MAX_IMAGE_CHOICE_REFS {
            return Err(LoadError::TooManyImageChoiceRefs { n: refs });
        }
        let digit_offsets = w
            .numbers
            .iter()
            .map(|n| &n.digits)
            .chain(
                w.judges
                    .iter()
                    .flat_map(|j| j.combos.iter().flatten().map(|c| &c.digits)),
            )
            .fold(0_usize, |n, d| n.saturating_add(d.offsets.len()));
        if digit_offsets > MAX_DIGIT_OFFSETS {
            return Err(LoadError::TooManyDigitOffsets { n: digit_offsets });
        }
        let keys = elements
            .iter()
            .map(|e| &e.track)
            .chain(w.judges.iter().flat_map(|j| j.tracks().map(|(_, t)| t)))
            .chain(w.image_choices.iter().flat_map(ImageChoiceDef::tracks))
            .chain(w.cover_paints.iter().filter_map(|p| p.gate_track.as_ref()))
            .chain(
                def.lanes
                    .iter()
                    .flat_map(|l| l.bar_groups.iter().map(|g| &g.track)),
            )
            .chain(
                sel.song_list
                    .iter()
                    .flat_map(SongListDef::parts)
                    .map(|p| &p.track),
            )
            .fold(0_usize, |n, t| n.saturating_add(t.key_count()));
        if keys > MAX_SKIN_KEYS {
            return Err(LoadError::TooManyKeys { n: keys });
        }
        if let Some(when) = whens.iter().position(|w| w.ty() != Ty::Bool) {
            return Err(LoadError::WhenNotBool { when });
        }
        if let Some(element) = elements
            .iter()
            .position(|e| e.visible.as_ref().is_some_and(|v| v.ty() != Ty::Bool))
        {
            return Err(LoadError::VisibleNotBool { element });
        }
        for (element, e) in elements.iter().enumerate() {
            match e.source {
                Source::Number(i) => {
                    if w.numbers
                        .get(index(i))
                        .is_some_and(|n| n.value.ty() != Ty::Int)
                    {
                        let error = NumberError::NotInt;
                        return Err(LoadError::Number { element, error });
                    }
                }
                Source::Judge(i) => {
                    if let Some((part, _)) = w
                        .judges
                        .get(index(i))
                        .into_iter()
                        .flat_map(JudgeDef::visibles)
                        .find(|(_, v)| v.ty() != Ty::Bool)
                    {
                        let error = JudgeError::VisibleNotBool { part };
                        return Err(LoadError::Judge { element, error });
                    }
                }
                Source::Image(_)
                | Source::Lanes
                | Source::Gauge(_)
                | Source::Text(_)
                | Source::ImageChoice(_)
                | Source::CoverPaint(_)
                | Source::SongList
                | Source::RatioBar(_)
                | Source::JudgeGraph(_)
                | Source::GaugeGraph(_)
                | Source::TimingGraph(_)
                | Source::BpmGraph(_)
                | Source::TimingVisualizer(_)
                | Source::HitErrorVisualizer(_)
                | Source::ChartImage { .. }
                | Source::Bga { .. }
                | Source::Movie { .. } => {}
            }
        }
        let mut slots = Vec::with_capacity(elements.len());
        for (element, e) in elements.iter().enumerate() {
            let slot =
                element_slot_of((e, element), &def, (whens.len(), builtin), present.as_ref())?;
            slots.push(slot);
            if let Source::Judge(i) = e.source
                && let Some((part, _)) = w
                    .judges
                    .get(index(i))
                    .into_iter()
                    .flat_map(JudgeDef::timers)
                    .find(|&(_, t)| screen_slot_of(t, whens.len(), builtin).is_none())
            {
                let error = JudgeError::UnknownTimer { part };
                return Err(LoadError::Judge { element, error });
            }
        }
        let images = def.sheet.images();
        let exists = |i: u32| usize::try_from(i).is_ok_and(|i| i < images.len());
        let frames = |i: u32| images.get(index(i)).map(|m| m.frames);
        if let Some(element) = elements.iter().position(|e| match e.source {
            Source::Image(_) | Source::Lanes | Source::ChartImage { .. } | Source::Bga { .. } => {
                false
            }
            Source::Movie { slot, .. } => def.sheet.movies().get(usize::from(slot)).is_none(),
            Source::CoverPaint(p) => w.cover_paints.get(index(p)).is_none(),
            Source::Number(i) => w.numbers.get(index(i)).is_none(),
            Source::Gauge(i) => w.gauges.get(index(i)).is_none(),
            Source::Judge(i) => w.judges.get(index(i)).is_none(),
            Source::Text(i) => w.texts.get(index(i)).is_none(),
            Source::ImageChoice(i) => w.image_choices.get(index(i)).is_none(),
            Source::SongList => sel.song_list.is_none(),
            Source::RatioBar(i) => sel.ratio_bars.get(index(i)).is_none(),
            Source::JudgeGraph(i) => res.judge_graphs.get(index(i)).is_none(),
            Source::GaugeGraph(i) => res.gauge_graphs.get(index(i)).is_none(),
            Source::TimingGraph(i) => res.timing_graphs.get(index(i)).is_none(),
            Source::BpmGraph(i) => play.bpm_graphs.get(index(i)).is_none(),
            Source::TimingVisualizer(i) => play.timing_visualizers.get(index(i)).is_none(),
            Source::HitErrorVisualizer(i) => play.hit_errors.get(index(i)).is_none(),
        }) {
            return Err(LoadError::UnknownWidget { element });
        }
        if let Some(element) = elements.iter().position(|e| match e.source {
            Source::Image(i) => !exists(i),
            Source::Lanes
            | Source::Number(_)
            | Source::Gauge(_)
            | Source::Judge(_)
            | Source::Text(_)
            | Source::ImageChoice(_)
            | Source::CoverPaint(_)
            | Source::SongList
            | Source::RatioBar(_)
            | Source::JudgeGraph(_)
            | Source::GaugeGraph(_)
            | Source::TimingGraph(_)
            | Source::BpmGraph(_)
            | Source::TimingVisualizer(_)
            | Source::HitErrorVisualizer(_)
            | Source::ChartImage { .. }
            | Source::Bga { .. }
            | Source::Movie { .. } => false,
        }) {
            return Err(LoadError::UnknownImage { element });
        }
        if let Some(graph) = res
            .judge_graphs
            .iter()
            .position(|g| !exists(g.chips) || !exists(g.solid))
        {
            return Err(LoadError::JudgeGraphImage { graph });
        }
        if let Some(element) = elements.iter().position(|e| {
            matches!(
                e.source,
                Source::JudgeGraph(_)
                    | Source::GaugeGraph(_)
                    | Source::TimingGraph(_)
                    | Source::BpmGraph(_)
                    | Source::TimingVisualizer(_)
                    | Source::HitErrorVisualizer(_)
            ) && e.place.native.is_some()
        }) {
            return Err(LoadError::GraphNative { element });
        }
        if let Some(graph) = res.gauge_graphs.iter().position(|g| !exists(g.solid)) {
            return Err(LoadError::GaugeGraphImage { graph });
        }
        if let Some(graph) = res.timing_graphs.iter().position(|g| !exists(g.solid)) {
            return Err(LoadError::TimingGraphImage { graph });
        }
        check_play_widgets(&play, &exists)?;
        check_selection_widgets(&sel, &frames, whens.len(), builtin, &def.sheet)?;
        check_pointer(&def, &sel.pointer)?;
        for (element, e) in elements.iter().enumerate() {
            let fonts = [def.sheet.font_count(), def.sheet.bitmap_font_count()];
            check_widget_images(element, e.source, w, &frames, fonts)?;
        }
        check_image_choices(w, &frames, whens.len(), builtin)?;
        check_cover_paints(w, images.len())?;
        if let Some((part, _)) = def
            .lanes
            .iter()
            .flat_map(LanesDef::images)
            .find(|&(_, i)| !exists(i))
        {
            return Err(LoadError::Lanes(LanesError::UnknownPart { part }));
        }
        let mut cycles = Vec::with_capacity(images.len());
        for (image, d) in images.iter().enumerate() {
            let cycle = match d.cycle {
                Some(c) => Some(Cycle {
                    period: c.period.0,
                    slot: screen_slot_of(c.timer, whens.len(), builtin)
                        .ok_or(LoadError::UnknownImageTimer { image })?,
                }),
                None => None,
            };
            cycles.push(cycle);
        }
        check_places(&def)?;
        for (element, e) in elements.iter().enumerate() {
            check_widget_params(element, e.source, w)?;
        }
        let widget = elements.iter().any(|e| e.source == Source::Lanes);
        let lanes = match (&def.lanes, widget) {
            (None, false) => None,
            (Some(_), false) => return Err(LoadError::Lanes(LanesError::MissingElement)),
            (None, true) => return Err(LoadError::Lanes(LanesError::MissingDef)),
            (Some(l), true) => {
                l.check().map_err(LoadError::Lanes)?;
                Some(l)
            }
        };
        let lanes_in = elements
            .iter()
            .find(|e| e.source == Source::Lanes)
            .map(|e| e.place.region);
        check_cover_gates(&def)?;
        if let Some(l) = lanes {
            check_bar_groups(l, whens.len(), lanes_in, l.reach())?;
        }
        check_follows(&def, lanes.map_or(0, LanesDef::reach))?;
        let mut ops = SkinOps::default();
        let per_element = elements.iter().flat_map(|e| {
            let value = match e.source {
                Source::Number(i) => w.numbers.get(index(i)).map(|n| &n.value),
                _ => choice_of(&def, e.source).map(|c| &c.value),
            };
            let judge = match e.source {
                Source::Judge(i) => w.judges.get(index(i)),
                _ => None,
            };
            value
                .into_iter()
                .chain(judge.into_iter().flat_map(|j| j.visibles().map(|(_, v)| v)))
        });
        let groups = lanes
            .into_iter()
            .flat_map(|l| l.bar_groups.iter().filter_map(|g| g.visible.as_ref()));
        let signature: &[OutTy] = present.as_ref().map_or(&[], |p| &p.signature);
        let base = match kind {
            ScreenKind::Selection => crate::SELECTION.fields.len(),
            ScreenKind::Result => crate::RESULT.fields.len(),
            ScreenKind::Decision => crate::DECISION.fields.len(),
            ScreenKind::Play => field::COUNT,
        };
        for (i, program) in whens
            .iter()
            .chain(elements.iter().filter_map(|e| e.visible.as_ref()))
            .chain(per_element)
            .chain(groups)
            .enumerate()
        {
            ops.charge(program).map_err(LoadError::Ops)?;
            if matches!(kind, ScreenKind::Play | ScreenKind::Decision) {
                check_outputs(program, base, signature, i < whens.len())?;
            }
        }
        check_slider_outputs(&def.widgets.cover_paints, signature)?;
        let present = present
            .map(|p| Present::verify(p, base, &mut ops))
            .transpose()
            .map_err(LoadError::Present)?;
        if let Some(list) = &sel.song_list {
            let lists = elements
                .iter()
                .filter(|e| e.source == Source::SongList)
                .count();
            let slots = list.placements.len();
            let arms = list
                .placements
                .iter()
                .flat_map(|p| p.iter())
                .filter_map(|p| p.part.visible.as_ref());
            let styles: Vec<&Program> = list
                .parts()
                .skip(2 * slots)
                .filter_map(|p| p.visible.as_ref())
                .collect();
            for _ in 0..lists {
                for program in arms.clone() {
                    ops.charge(program).map_err(LoadError::Ops)?;
                }
                for &program in &styles {
                    for _ in 0..slots {
                        ops.charge(program).map_err(LoadError::Ops)?;
                    }
                }
            }
        }
        let widget_quads = elements.iter().fold(0_u64, |n, e| {
            n + u64::from(worst(e, w, &sel, &res, &play, kind == ScreenKind::Play))
        });
        if widget_quads > u64::from(MAX_WIDGET_QUADS) {
            return Err(LoadError::TooManyWidgetQuads { n: widget_quads });
        }
        let widget_quads = u32::try_from(widget_quads).unwrap_or(MAX_WIDGET_QUADS);
        let image = |i: u32| {
            let m = images.get(index(i));
            ImageRef {
                first: m.map_or(0, |m| m.first),
                frames: m.map_or(0, |m| m.frames),
                cycle: cycles.get(index(i)).copied().flatten(),
                filter: m.map_or(Filter::Linear, |m| m.filter),
            }
        };
        let n_whens = whens.len();
        let slot = |t: TimerRef| screen_slot_of(t, n_whens, builtin).unwrap_or(usize::MAX);
        let checked = lanes.is_some();
        let lanes = def
            .lanes
            .take()
            .filter(|_| checked)
            .map(|l| Lanes::new(l, image, slot));
        let regions = regions(&def, lanes.as_ref(), &sel);
        let WidgetDefs {
            numbers,
            gauges,
            judges,
            texts,
            image_choices,
            cover_paints,
        } = def.widgets;
        let cover_paints: Box<[CoverPaint]> = cover_paints
            .into_iter()
            .map(|p| CoverPaint {
                image: match p.image {
                    CoverImage::Image(i) => PaintImage::Image(image(i)),
                    CoverImage::Choice(i) => PaintImage::Choice(index(i)),
                },
                slider: p.slider,
                motion: p.motion,
                trim: p.trim,
                gate: p.gate_track,
            })
            .collect();
        let image_choices: Box<[ImageChoice]> = image_choices
            .into_iter()
            .map(|d| ImageChoice {
                value: d.value,
                past_table: d.past_table,
                parts: d
                    .choices
                    .into_iter()
                    .map(|c| {
                        c.map(|c| {
                            let base = image(c.span.image);
                            ChoicePart {
                                image: ImageRef {
                                    first: base.first.saturating_add(u32::from(c.span.first)),
                                    frames: c.span.frames,
                                    cycle: c.cycle.map(|cycle| Cycle {
                                        period: cycle.period.0,
                                        slot: slot(cycle.timer),
                                    }),
                                    filter: base.filter,
                                },
                                track: c.track,
                                native: c.native,
                            }
                        })
                    })
                    .collect(),
            })
            .collect();
        let numbers: Box<[Number]> = numbers
            .into_iter()
            .map(|n| Number {
                digits: Digits::new(n.digits, image),
                value: n.value,
            })
            .collect();
        let gauges = gauges.iter().map(|g| Gauge::new(g, image)).collect();
        let judges = judges
            .into_iter()
            .map(|j| Judge {
                grades: j.grades.map(|g| {
                    g.map(|g| GradeImage {
                        image: image(g.image),
                        slot: slot(g.timer),
                        track: g.track,
                        pivot: g.pivot.fractions(),
                        blend: g.blend,
                        visible: g.visible,
                        native: g.native,
                        follow: g.follow,
                        attachment: g.attachment,
                    })
                }),
                combos: j.combos.map(|c| {
                    c.map(|c| ComboStrip {
                        digits: Digits::new(c.digits, image),
                        slot: slot(c.timer),
                        track: c.track,
                        attach: c.attach,
                        pivot: c.pivot.fractions(),
                        blend: c.blend,
                        visible: c.visible,
                        native: c.native,
                    })
                }),
                shift: j.shift,
            })
            .collect();
        let mut text_slots = 0_u16;
        let (mut targets, mut row_hits) = (0_usize, 0_usize);
        let mut search_boxes = 0_usize;
        let SelectionDefs {
            song_list,
            ratio_bars,
            pointer,
            judge_graphs: _,
            bpm_graphs: _,
        } = sel;
        let mut pointers = vec![None; def.elements.len()];
        for p in pointer {
            if let Some(slot) = pointers.get_mut(index(p.element)) {
                *slot = Some(p);
            }
        }
        let song_list = song_list.map(|l| song_list_of(l, &image, &slot));
        let list_slots = song_list.as_ref().map_or(0, |l| l.placements.len());
        let ratio_bars: Box<[RatioBar]> = ratio_bars
            .into_iter()
            .map(|def| RatioBar {
                def,
                image: image(def.image),
            })
            .collect();
        let judge_graphs: Box<[JudgeGraph]> = res
            .judge_graphs
            .into_iter()
            .map(|def| JudgeGraph {
                def,
                chips: image(def.chips),
                solid: image(def.solid),
            })
            .collect();
        let gauge_graphs: Box<[GaugeGraph]> = res
            .gauge_graphs
            .into_iter()
            .map(|def| GaugeGraph {
                def,
                solid: image(def.solid),
            })
            .collect();
        let timing_graphs: Box<[TimingGraph]> = res
            .timing_graphs
            .into_iter()
            .map(|def| TimingGraph {
                def,
                solid: image(def.solid),
            })
            .collect();
        let mut plan = GraphPlan::default();
        let mut bpm_plan = Vec::new();
        let mut timing_plan = Vec::new();
        let mut hit_plan = Vec::new();
        for e in &def.elements {
            match e.source {
                Source::JudgeGraph(i) if kind == ScreenKind::Play => {
                    plan.notes = true;
                    plan.judgments |= judge_graphs
                        .get(index(i))
                        .is_some_and(|g| g.def.kind != JudgeGraphKind::Notes);
                }
                Source::BpmGraph(i) => {
                    if let Some(&g) = play.bpm_graphs.get(index(i)) {
                        bpm_plan.push((g, bpm_size(e)));
                    }
                }
                Source::TimingVisualizer(i) => {
                    if let Some(&v) = play.timing_visualizers.get(index(i)) {
                        timing_plan.push(v);
                    }
                }
                Source::HitErrorVisualizer(i) => {
                    if let Some(&v) = play.hit_errors.get(index(i)) {
                        hit_plan.push(v);
                    }
                }
                _ => {}
            }
        }
        plan.bpm = bpm_plan.into_boxed_slice();
        plan.timing = timing_plan.into_boxed_slice();
        plan.hit = hit_plan.into_boxed_slice();
        let bpm_graphs: Box<[BpmGraph]> = play
            .bpm_graphs
            .into_iter()
            .map(|def| BpmGraph {
                def,
                solid: image(def.solid),
            })
            .collect();
        let timing_visualizers: Box<[TimingVisualizer]> = play
            .timing_visualizers
            .into_iter()
            .map(|def| TimingVisualizer {
                def,
                solid: image(def.solid),
            })
            .collect();
        let hit_errors: Box<[HitError]> = play
            .hit_errors
            .into_iter()
            .map(|def| HitError {
                def,
                solid: image(def.solid),
            })
            .collect();
        let (mut bpm_slot, mut timing_slot, mut hit_slot) = (0, 0, 0);
        let next = |n: &mut usize| {
            *n += 1;
            *n - 1
        };
        let elements: Box<[Element]> = def
            .elements
            .into_iter()
            .zip(slots)
            .zip(pointers)
            .map(|((e, slot), pointer)| Element {
                pointer_region: pointer
                    .as_ref()
                    .map(|p| p.region.clone().unwrap_or_else(|| e.track.clone())),
                loading: {
                    let choice = |i: usize| image_choices.get(i).map(|c| &c.value);
                    let value = match e.source {
                        Source::Number(i) => numbers.get(index(i)).map(|n| &n.value),
                        Source::ImageChoice(i) => choice(index(i)),
                        Source::CoverPaint(p) => {
                            match cover_paints.get(index(p)).map(|p| p.image) {
                                Some(PaintImage::Choice(i)) => choice(i),
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    let rate = match e.source {
                        Source::RatioBar(i) => match ratio_bars.get(index(i)).map(|b| b.def.source)
                        {
                            Some(RatioSource::Score(r)) => {
                                Need::of_class(Some(loading_rate(r)), CHOSEN_SCORE)
                            }
                            Some(s) => s.field().map_or_else(Need::default, |(slot, _)| {
                                Need::of_class(crate::loading_field(slot), 0)
                            }),
                            None => Need::default(),
                        },
                        _ => Need::default(),
                    };
                    Need::of(e.visible.as_ref()).and(Need::of(value)).and(rate)
                },
                kind: match e.source {
                    Source::Image(i) => Kind::Image(image(i)),
                    Source::Lanes => Kind::Lanes,
                    Source::Number(i) => Kind::Number(index(i)),
                    Source::Gauge(i) => Kind::Gauge(index(i)),
                    Source::Judge(i) => Kind::Judge(index(i)),
                    Source::ImageChoice(i) => Kind::ImageChoice(index(i)),
                    Source::CoverPaint(p) => Kind::CoverPaint(index(p)),
                    Source::SongList => Kind::SongList,
                    Source::RatioBar(i) => {
                        let changeable = matches!(
                            ratio_bars.get(index(i)).map(|b| b.def.form),
                            Some(RatioForm::Slider {
                                changeable: true,
                                ..
                            })
                        );
                        let hit = changeable.then(|| next(&mut targets));
                        Kind::RatioBar(index(i), hit)
                    }
                    Source::JudgeGraph(i) => Kind::JudgeGraph(index(i)),
                    Source::GaugeGraph(i) => Kind::GaugeGraph(index(i)),
                    Source::TimingGraph(i) => Kind::TimingGraph(index(i)),
                    Source::BpmGraph(i) => Kind::BpmGraph(index(i), next(&mut bpm_slot)),
                    Source::TimingVisualizer(i) => {
                        Kind::TimingVisualizer(index(i), next(&mut timing_slot))
                    }
                    Source::HitErrorVisualizer(i) => Kind::HitError(index(i), next(&mut hit_slot)),
                    Source::ChartImage {
                        which,
                        filter,
                        stretch,
                    } => Kind::ChartImage(which, filter, stretch),
                    Source::Bga { stretch } => Kind::Bga(stretch),
                    Source::Movie { slot, stretch } => Kind::Movie(slot, stretch),
                    Source::Text(i) => {
                        let def = texts.get(index(i));
                        let text = Text {
                            slot: text_slots,
                            align: def.map_or(Align::Left, |d| d.align),
                            overflow: def.map_or(Overflow::Spill, |d| d.overflow),
                            bitmap: match def.map(|d| d.font) {
                                Some(FontRef::Bitmap(f)) => Some(f),
                                _ => None,
                            },
                        };
                        text_slots = text_slots.saturating_add(1);
                        Kind::Text(index(i), text)
                    }
                },
                track: e.track,
                slot,
                visible: e.visible,
                key: RunKey {
                    blend: e.blend,
                    clip: e.clip,
                },
                region: e.place.region,
                pivot: e.place.pivot.fractions(),
                bind: e.place.bind,
                fill: e.place.fill,
                native: e.place.native,
                follow: e.place.follow,
                angle: e.place.angle,
                hover: pointer.as_ref().and_then(|p| p.hover),
                press: {
                    let press = match e.source {
                        Source::SongList => {
                            let first = u16::try_from(row_hits).unwrap_or(u16::MAX);
                            row_hits = row_hits.saturating_add(list_slots);
                            Some(Press::List { first })
                        }
                        Source::Text(_) if pointer.as_ref().is_some_and(|p| p.search) => {
                            Some(Press::Search {
                                index: u8::try_from(next(&mut search_boxes)).unwrap_or(u8::MAX),
                            })
                        }
                        Source::Image(_) | Source::ImageChoice(_) => {
                            pointer.as_ref().and_then(|p| p.action).map(Press::Action)
                        }
                        _ => None,
                    };
                    press.map(|p| (next(&mut targets), p))
                },
            })
            .collect();
        let whens_need = def.whens.iter().map(|w| Need::of(Some(w))).collect();
        let panels_drawn = [
            selection_timer::PANEL1,
            selection_timer::PANEL2,
            selection_timer::PANEL3,
        ]
        .map(|timer| {
            kind == ScreenKind::Selection
                && elements.iter().any(|e| {
                    e.slot == usize::from(timer)
                        || e.visible
                            .as_ref()
                            .is_some_and(|v| v.reads_on_positively(timer))
                })
        });
        Ok(Self {
            elements,
            whens: def.whens.into_boxed_slice(),
            whens_need,
            present,
            ops,
            sheet_id: def.sheet.id(),
            frame_count: def.sheet.frame_count(),
            sheet: def.sheet,
            regions,
            lanes,
            numbers,
            gauges,
            judges,
            texts: texts.into_boxed_slice(),
            image_choices,
            cover_paints,
            text_slots,
            widget_quads,
            bomb_up_to: def.bomb_up_to,
            close: def.close,
            loadend: def.loadend,
            kind,
            song_list,
            ratio_bars,
            judge_graphs,
            result_timing: res.timing,
            decision_timing: crate::decision::DecisionTiming::default(),
            play_ending: PlayEnding::default(),
            gauge_graphs,
            timing_graphs,
            bpm_graphs,
            timing_visualizers,
            hit_errors,
            plan,
            targets,
            search_boxes,
            row_hits,
            outputs: 0,
            id: NEXT_SKIN.fetch_add(1, Ordering::Relaxed),
            chart_layer_dropped: false,
            panels_drawn,
        })
    }

    #[must_use]
    pub fn close(&self) -> Option<TimeUs> {
        self.close
    }

    #[must_use]
    pub fn loadend(&self) -> Option<TimeUs> {
        self.loadend
    }

    #[must_use]
    pub fn result_timing(&self) -> crate::result::ResultTiming {
        self.result_timing
    }

    #[must_use]
    pub fn decision_timing(&self) -> crate::decision::DecisionTiming {
        self.decision_timing
    }

    #[must_use]
    pub fn frame_count(&self) -> usize {
        self.frame_count
    }

    #[must_use]
    pub fn sheet(&self) -> &Sheet {
        &self.sheet
    }

    pub fn atlas(
        &self,
        variant: Variant,
        limits: AtlasLimits,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Atlas, AtlasError> {
        self.sheet
            .atlas_keeping(variant, limits, self.kept_layers(), cancel)
    }

    #[must_use]
    pub fn kept_layers(&self) -> KeptLayers {
        KeptLayers {
            text: self.has_outline_text(),
            chart: self.has_chart_images() && self.kind != ScreenKind::Selection,
        }
    }

    #[must_use]
    pub fn has_chart_images(&self) -> bool {
        !self.chart_layer_dropped
            && self
                .elements
                .iter()
                .any(|e| matches!(e.kind, Kind::ChartImage(..)))
    }

    #[must_use]
    pub fn chart_cells(&self, target: [u32; 2], side: u32) -> ChartCells {
        let scale = self.fit(target).0.min(MAX_CELL_SCALE);
        let side = side.max(MIN_TEXT_SIDE);
        self.elements.iter().fold(ChartCells::NONE, |cells, e| {
            let Kind::ChartImage(which, _, stretch) = e.kind else {
                return cells;
            };
            let Some((_, cap)) = which.slot(side) else {
                return cells;
            };
            let rect_bound = stretch.bounded()
                && e.region == Region::Screen
                && e.fill == Fill::None
                && e.bind == Bind::None
                && e.native.is_none();
            let reach = if rect_bound {
                e.track.rects().fold([0, 0], |[rw, rh], [_, _, w, h]| {
                    [
                        rw.max(scale.ceil(w.unsigned_abs())),
                        rh.max(scale.ceil(h.unsigned_abs())),
                    ]
                })
            } else {
                cap.size()
            };
            cells.holding(which, Slot::cell(reach, cap), stretch == ChartStretch::Fill)
        })
    }

    pub fn fit_chart_layer(&mut self, variant: Variant, limits: AtlasLimits) -> Option<AtlasError> {
        let kept = self.kept_layers();
        if !kept.chart {
            return None;
        }
        let refused = match self.sheet.plan_keeping(variant, limits, kept) {
            Err(
                e @ (AtlasError::AtlasTooLarge { .. }
                | AtlasError::TooManyPages
                | AtlasError::Limits),
            ) => e,
            Ok(_) | Err(_) => return None,
        };
        let without = KeptLayers {
            chart: false,
            ..kept
        };
        self.sheet.plan_keeping(variant, limits, without).ok()?;
        self.without_chart_layer();
        Some(refused)
    }

    pub fn without_chart_layer(&mut self) {
        self.chart_layer_dropped = true;
    }

    #[must_use]
    pub fn has_outline_text(&self) -> bool {
        self.text_fonts()
            .any(|f| matches!(f, FontRef::Default | FontRef::File(_)))
    }

    fn text_fonts(&self) -> impl Iterator<Item = FontRef> + '_ {
        self.texts.iter().map(|t| t.font).chain(
            self.song_list
                .iter()
                .flat_map(|l| l.text.iter().flatten().map(|t| t.content.1)),
        )
    }

    #[must_use]
    pub fn outline_fonts(&self) -> Vec<u32> {
        let mut fonts: Vec<u32> = self
            .text_fonts()
            .filter_map(|f| match f {
                FontRef::File(f) => Some(f),
                FontRef::Default | FontRef::Bitmap(_) => None,
            })
            .collect();
        fonts.sort_unstable();
        fonts.dedup();
        fonts
    }

    #[must_use]
    pub fn ops(&self) -> SkinOps {
        self.ops
    }

    #[must_use]
    pub fn program_callbacks(&self) -> usize {
        self.present.as_ref().map_or(0, Present::len)
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn program_structure(&self) -> String {
        format!("{:?}", self.present)
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn element_timers(&self) -> Vec<TimerRef> {
        let builtin = builtin_timers(self.kind);
        let whens = builtin + self.whens.len();
        let at = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
        self.elements
            .iter()
            .map(|e| match e.slot {
                s if s < builtin => TimerRef::Builtin(at(s)),
                s if s < whens => TimerRef::When(at(s - builtin)),
                s => TimerRef::Output(at(s - whens)),
            })
            .collect()
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn gauge_shapes(&self) -> Vec<(u16, crate::widget::gauge::Motion)> {
        self.gauges.iter().map(|g| (g.segments, g.motion)).collect()
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn program_slotted(&self) -> Vec<bool> {
        self.present
            .as_ref()
            .map_or_else(Vec::new, |p| p.slotted().to_vec())
    }

    #[must_use]
    pub fn bar_group_count(&self) -> usize {
        self.lanes.as_ref().map_or(0, |l| l.bar_groups.len())
    }

    #[must_use]
    pub fn bar_group_scratch_bytes() -> usize {
        BarScratch::group_bytes()
    }

    #[must_use]
    pub fn digit_offset_count(&self) -> usize {
        let numbers = self.numbers.iter().map(|n| n.digits.offsets.len());
        let combos = self
            .judges
            .iter()
            .flat_map(|j| j.combos.iter().flatten().map(|c| c.digits.offsets.len()));
        numbers.chain(combos).sum()
    }

    #[must_use]
    pub fn choice_ref_count(&self) -> usize {
        self.image_choices.iter().map(|c| c.parts.len()).sum()
    }

    #[must_use]
    pub fn clip_count(&self) -> usize {
        self.elements
            .iter()
            .filter_map(|e| e.key.clip)
            .map(|c| usize::from(c.0) + 1)
            .max()
            .unwrap_or(0)
    }

    #[must_use]
    pub fn quad_capacity(&self) -> u32 {
        let images = self
            .elements
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    Kind::Image(_)
                        | Kind::ImageChoice(_)
                        | Kind::CoverPaint(_)
                        | Kind::RatioBar(..)
                        | Kind::ChartImage(..)
                )
            })
            .count();
        let lanes = if self.lanes.is_some() {
            LANE_QUADS + LANE_RESERVED
        } else {
            0
        };
        u32::try_from(images)
            .unwrap_or(u32::MAX)
            .saturating_add(self.widget_quads)
            .saturating_add(lanes)
    }

    #[must_use]
    pub fn run_capacity(&self) -> u32 {
        self.quad_capacity()
    }

    #[must_use]
    pub fn canvas(&self, target: [u32; 2]) -> Canvas {
        Canvas::new(target, self.regions.fit)
    }

    #[must_use]
    pub fn placement(&self, canvas: &Canvas, layout: &Layout, scratch: Side) -> Placement {
        self.regions
            .place(self.lanes.as_ref(), canvas, layout, scratch)
    }

    #[must_use]
    pub fn controls(&self, r: Region) -> Controls {
        self.regions.controls(r)
    }

    #[must_use]
    pub fn variant(&self, target: [u32; 2], layout: &Layout) -> Variant {
        let (fit, cw, ch) = self.fit(target);
        let (fw, fh) = (cw.mul(Ratio(1, 1_920)), ch.mul(Ratio(1, 1_080)));
        let k = u128::from(self.regions.lane_width(layout).min(100));
        let one = Ratio(1, 1);
        let hi = self.elements.iter().any(|e| {
            let adjust = self.regions.effective(e.region, layout);
            let never = e.visible.as_ref().and_then(Program::constant) == Some(0);
            if !adjust.visible || never || matches!(e.kind, Kind::Text(..)) {
                return false;
            }
            let fill = match e.fill {
                Fill::None => one,
                Fill::Cover => fw.max(fh),
                Fill::Stretch => fw.min(fh),
            };
            let scale = Ratio(u128::from(adjust.scale), 100);
            let placed = fit.mul(scale).mul(fill);
            let lane = |bind: Bind| {
                if bind == Bind::None {
                    one
                } else {
                    Ratio(k, 100)
                }
            };
            if matches!(e.kind, Kind::Lanes) {
                let groups = self.lanes.iter().flat_map(|l| &l.bar_groups);
                return placed.mul(Ratio(k, 100)).gt(one)
                    || groups
                        .filter(|g| g.visible.as_ref().and_then(Program::constant) != Some(0))
                        .any(|g| placed.mul(lane(g.bind)).gt(one));
            }
            placed.mul(lane(e.bind)).gt(one)
        });
        if hi { Variant::Hi } else { Variant::Lo }
    }

    fn fit(&self, target: [u32; 2]) -> (Ratio, Ratio, Ratio) {
        let [tw, th] = target.map(|v| u128::from(v.max(1)));
        let wide = tw * 9 >= th * 16;
        let [max_w, max_h] = MAX_CANVAS.map(u128::from);
        if self.regions.fit == Fit::Fixed {
            let fit = Ratio(tw, 1_920).min(Ratio(th, 1_080));
            (fit, Ratio(1_920, 1), Ratio(1_080, 1))
        } else if wide {
            let cw = if tw > 4 * th {
                Ratio(max_w, 1)
            } else {
                Ratio(1_080 * tw, th)
            };
            (Ratio(th, 1_080), cw, Ratio(1_080, 1))
        } else {
            let ch = if th > 2 * tw {
                Ratio(max_h, 1)
            } else {
                Ratio(1_920 * th, tw)
            };
            (Ratio(tw, 1_920), Ratio(1_920, 1), ch)
        }
    }

    #[must_use]
    pub fn text_slots(&self) -> usize {
        usize::from(self.text_slots)
    }

    #[must_use]
    pub fn text_requests(
        &self,
        chart: &ChartText<'_>,
        target: [u32; 2],
        layout: &Layout,
    ) -> Vec<TextRequest> {
        self.text_requests_with(chart, &ScreenText::default(), target, layout)
    }

    fn text_requests_with(
        &self,
        chart: &ChartText<'_>,
        screen: &ScreenText<'_>,
        target: [u32; 2],
        layout: &Layout,
    ) -> Vec<TextRequest> {
        let (fit, ..) = self.fit(target);
        let mut out = Vec::new();
        for e in &self.elements {
            let Kind::Text(i, t) = e.kind else {
                continue;
            };
            if e.visible.as_ref().and_then(Program::constant) == Some(0) {
                continue;
            }
            let Some(def) = self.texts.get(i) else {
                continue;
            };
            if t.bitmap.is_some() {
                continue;
            }
            let s = text::clean(&def.value.resolve_with(chart, screen));
            if s.is_empty() {
                continue;
            }
            out.push(TextRequest {
                slot: t.slot,
                text: s,
                font: def.font,
                em_px: self.em_px(&e.track, e.region, fit, layout),
            });
        }
        out
    }

    fn em_px(&self, track: &Track, region: Region, fit: Ratio, layout: &Layout) -> f32 {
        let h = track.rects().map(|[.., h]| h).max().unwrap_or(0);
        let h = u128::try_from(h).unwrap_or(0);
        let scale = self.regions.effective(region, layout).scale;
        let em = Ratio(h, 1).mul(fit).mul(Ratio(u128::from(scale), 100));
        f32_of(em.0 as f64 / em.1 as f64).min(MAX_TEXT_EM_PX)
    }

    pub fn attach_bitmap_text(&self, play: &mut Play, chart: &ChartText<'_>) {
        play.set_bitmap(self.bitmap_lines(chart, &ScreenText::default()));
    }

    fn bitmap_lines(
        &self,
        chart: &ChartText<'_>,
        screen: &ScreenText<'_>,
    ) -> Box<[Option<GlyphLine>]> {
        let mut lines = vec![None; self.text_slots()];
        for e in &self.elements {
            let Kind::Text(i, t) = e.kind else {
                continue;
            };
            let (Some(font), Some(def)) = (t.bitmap, self.texts.get(i)) else {
                continue;
            };
            if e.visible.as_ref().and_then(Program::constant) == Some(0) {
                continue;
            }
            let s = text::clean(&def.value.resolve_with(chart, screen));
            if let Some(slot) = lines.get_mut(usize::from(t.slot)) {
                *slot = glyphs::layout(&self.sheet, font, &s);
            }
        }
        lines.into_boxed_slice()
    }

    pub fn attach_text(&self, play: &mut Play, table: TextTable) -> Result<(), TextTableError> {
        let expected = self.text_slots();
        if table.len() != expected {
            return Err(TextTableError::Len {
                expected,
                got: table.len(),
            });
        }
        play.set_text(table);
        Ok(())
    }

    #[must_use]
    pub fn prepare_loading(&self, scratch: Side) -> Loading {
        if self.kind != ScreenKind::Play {
            return Loading::inert(scratch);
        }
        Loading::new(self.whens.len(), self.text_slots(), scratch)
    }

    #[must_use]
    pub fn names_text_slot(&self, which: TextSlots, slot: u16) -> bool {
        self.named_slots(which).any(|(s, ..)| s == slot)
    }

    fn named_slots(
        &self,
        which: TextSlots,
    ) -> impl Iterator<Item = (u16, &TextValue, Option<u32>)> {
        self.elements.iter().filter_map(move |e| match e.kind {
            Kind::Text(i, t) => self
                .texts
                .get(i)
                .filter(|d| which.names(&d.value))
                .map(|d| (t.slot, &d.value, t.bitmap)),
            _ => None,
        })
    }

    pub fn install_loading_text(
        &self,
        loading: &mut Loading,
        which: TextSlots,
        table: &TextTable,
    ) -> Result<(), TextTableError> {
        let expected = self.text_slots();
        if table.len() != expected {
            return Err(TextTableError::Len {
                expected,
                got: table.len(),
            });
        }
        for (slot, ..) in self.named_slots(which) {
            loading.text_mut().set(slot, table.get(slot).copied());
        }
        Ok(())
    }

    #[must_use]
    pub fn loading_bitmap_lines(&self, which: TextSlots, chart: &ChartText<'_>) -> BitmapLines {
        let mut lines = vec![None; self.text_slots()];
        for (slot, value, font) in self.named_slots(which) {
            let Some(font) = font else {
                continue;
            };
            if let Some(s) = lines.get_mut(usize::from(slot)) {
                *s = glyphs::layout(&self.sheet, font, &text::clean(&value.resolve(chart)));
            }
        }
        BitmapLines::new(lines.into_boxed_slice())
    }

    pub fn install_loading_bitmap_lines(
        &self,
        loading: &mut Loading,
        which: TextSlots,
        mut lines: BitmapLines,
    ) -> Result<(), TextTableError> {
        let expected = self.text_slots();
        if lines.len() != expected {
            return Err(TextTableError::Len {
                expected,
                got: lines.len(),
            });
        }
        for (slot, _, font) in self.named_slots(which) {
            if font.is_none() {
                continue;
            }
            if let Some(s) = loading.bitmap_mut().get_mut(usize::from(slot)) {
                *s = lines.take(slot);
            }
        }
        Ok(())
    }

    pub fn install_loading_bitmap_text(
        &self,
        loading: &mut Loading,
        which: TextSlots,
        chart: &ChartText<'_>,
    ) {
        let lines = self.loading_bitmap_lines(which, chart);
        let _ = self.install_loading_bitmap_lines(loading, which, lines);
    }

    pub fn clear_loading_text(&self, loading: &mut Loading, which: TextSlots) {
        for (slot, ..) in self.named_slots(which) {
            loading.text_mut().set(slot, None);
            if let Some(s) = loading.bitmap_mut().get_mut(usize::from(slot)) {
                *s = None;
            }
        }
    }

    fn program_timers(&self) -> usize {
        self.present.as_ref().map_or(0, Present::timers)
    }

    fn program_slots(&self) -> usize {
        self.present
            .as_ref()
            .map_or(0, |p| crate::output::slots(p.len()))
    }

    pub fn prepare(&self, chart: &Chart, ctx: &PlayContext<'_>) -> Result<Play, PrepareError> {
        if self.kind != ScreenKind::Play {
            return Err(PrepareError::Kind);
        }
        Play::new(
            chart,
            ctx,
            self.present.as_ref(),
            self.whens.len(),
            self.lanes.is_some(),
            self.bar_group_count(),
            self.bomb_up_to,
            &self.plan,
        )
    }

    pub fn build(
        &self,
        play: &mut Play,
        frame: &SkinFrame<'_>,
        uvs: &UvTable,
        out: &mut QuadBatch,
    ) -> Result<(), BuildError> {
        if self.kind != ScreenKind::Play {
            return Err(BuildError::Kind);
        }
        play.check()?;
        if play.slots() != usize::from(BUILTIN) + self.whens.len() + self.program_timers()
            || play.field_count() != field::COUNT + self.program_slots()
            || play.bar_capacity() != self.bar_group_count()
            || uvs.sheet_id() != self.sheet_id
            || uvs.frames().len() != self.frame_count
        {
            return Ok(());
        }
        let canvas = self.canvas(frame.target);
        let placement = self.placement(&canvas, frame.layout, play.scratch());
        play.fill(frame, &self.whens, self.present.as_ref())?;
        let mut bars = play.take_bars();
        let shown = &*play;
        let rt = Runtime {
            starts: shown.starts(),
            state: shown.state(),
            text: shown.text(),
            bitmap: shown.bitmap(),
            chart: Some(shown.drawable_chart()),
        };
        let scene = Scene {
            turntable: frame.turntable,
            now: frame.now,
            display: TimeUs(frame.now.0.saturating_add(frame.display_offset.0)),
            lanes: frame.lanes,
            complete: frame.complete,
            hidden_enabled: frame.readouts.covers.hidden_enabled,
            phase: Phase::Play {
                play: shown,
                notes: frame.notes,
                gauges: frame.gauges,
                shown: frame.gauge,
                offsets: frame.offsets,
                judgments: frame.judgments,
            },
        };
        self.draw(&rt, &scene, bars.as_mut(), uvs, &canvas, &placement, out);
        play.restore_bars(bars);
        Ok(())
    }

    pub fn build_loading(
        &self,
        loading: &mut Loading,
        frame: &LoadingFrame<'_>,
        uvs: &UvTable,
        out: &mut QuadBatch,
    ) -> Result<(), BuildError> {
        if self.kind != ScreenKind::Play {
            return Err(BuildError::Kind);
        }
        if let Some(e) = loading.refused() {
            return Err(e);
        }
        if loading.slots() != usize::from(BUILTIN) + self.whens.len()
            || uvs.sheet_id() != self.sheet_id
            || uvs.frames().len() != self.frame_count
        {
            return Ok(());
        }
        let canvas = self.canvas(frame.target);
        let placement = self.placement(&canvas, frame.layout, loading.scratch());
        loading.fill(frame, &self.whens, &self.whens_need)?;
        let rt = Runtime {
            starts: loading.starts(),
            state: loading.state(),
            text: loading.text(),
            bitmap: loading.bitmap(),
            chart: loading.drawable_chart(),
        };
        let scene = Scene {
            turntable: frame.turntable,
            now: frame.now,
            display: frame.now,
            lanes: frame.lanes,
            complete: false,
            hidden_enabled: frame.covers.hidden_enabled,
            phase: Phase::Loading {
                loading,
                gauge: frame.gauge,
                chosen: loading.chosen(frame),
                movies: loading.movies(),
            },
        };
        self.draw(&rt, &scene, None, uvs, &canvas, &placement, out);
        Ok(())
    }

    #[must_use]
    pub fn kind(&self) -> ScreenKind {
        self.kind
    }

    #[must_use]
    pub fn draws_panel(&self, panel: usize) -> bool {
        self.panels_drawn.get(panel).copied().unwrap_or(false)
    }

    #[must_use]
    pub fn song_list_slots(&self) -> usize {
        self.song_list.as_ref().map_or(0, |l| l.placements.len())
    }

    #[must_use]
    pub fn song_list_center(&self) -> usize {
        self.song_list.as_ref().map_or(0, |l| l.center)
    }

    #[must_use]
    pub fn with_outputs(mut self, n: usize) -> Self {
        self.outputs = n;
        self
    }

    #[must_use]
    pub fn with_play_ending(mut self, ending: PlayEnding) -> Self {
        if self.kind == ScreenKind::Play {
            self.play_ending = ending;
        }
        self
    }

    #[must_use]
    pub fn play_ending(&self) -> PlayEnding {
        self.play_ending
    }

    #[must_use]
    pub fn outputs(&self) -> usize {
        self.outputs
    }

    #[must_use]
    pub fn prepare_selection(&self) -> Selection {
        if self.kind != ScreenKind::Selection {
            return Selection::inert(self.id);
        }
        Selection::new(
            self.id,
            true,
            self.whens.len(),
            self.text_slots(),
            self.song_list_slots(),
            [self.targets, self.row_hits, self.search_boxes],
            self.outputs,
        )
    }

    fn owns(&self, sel: &Selection) -> bool {
        self.kind == ScreenKind::Selection
            && sel.live
            && sel.skin == self.id
            && sel.slots() == usize::from(selection_timer::BUILTIN) + self.whens.len()
            && sel.rows.len() == self.song_list_slots()
            && sel.targets.len() == self.targets
            && sel.row_hits.len() == self.row_hits
            && sel.search.len() == self.search_boxes
            && sel.text.len() == self.text_slots()
    }

    pub fn update_selection(
        &self,
        sel: &mut Selection,
        view: &SelectionView,
        labels: &SelectionLabels,
    ) -> Result<(), SelectionError> {
        if !self.owns(sel) {
            return Err(SelectionError::Kind);
        }
        sel.update(view, labels, self.song_list_center());
        let graphs = view.selected.as_ref().and_then(|c| c.graphs.as_ref());
        sel.take_graphs(graphs, &self.plan.bpm);
        Ok(())
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn update_selection_settings(
        &self,
        sel: &mut Selection,
        settings: &SelectionSettings,
    ) -> Result<(), SelectionError> {
        if !self.owns(sel) {
            return Err(SelectionError::Kind);
        }
        sel.settings(settings);
        Ok(())
    }

    #[must_use]
    pub fn selection_text_requests(
        &self,
        sel: &Selection,
        target: [u32; 2],
        layout: &Layout,
    ) -> SelectionRequests {
        let mut out = SelectionRequests::default();
        if !self.owns(sel) {
            return out;
        }
        let (fit, ..) = self.fit(target);
        let em = |track: &Track, region: Region| self.em_px(track, region, fit, layout);
        let strings = &sel.strings;
        let chart = strings.chart();
        for e in &self.elements {
            let Kind::Text(i, t) = e.kind else {
                continue;
            };
            let Some(def) = self.texts.get(i) else {
                continue;
            };
            if t.bitmap.is_some() || e.visible.as_ref().and_then(Program::constant) == Some(0) {
                continue;
            }
            let s = clean(&def.value.resolve_with(&chart, &strings.screen()));
            if !s.is_empty() {
                out.texts.push(TextRequest {
                    slot: t.slot,
                    text: s,
                    font: def.font,
                    em_px: em(&e.track, e.region),
                });
            }
        }
        let (Some(list), Some(region)) = (&self.song_list, self.song_list_region()) else {
            return out;
        };
        for (i, (row, s)) in sel.rows.iter().zip(sel.row_strings.iter()).enumerate() {
            let Some(t) = row
                .style
                .and_then(|s| list.text.get(s.index()))
                .and_then(Option::as_ref)
            else {
                continue;
            };
            let (text, font) = t.content;
            if text.bitmap.is_some() {
                continue;
            }
            let s = clean(s);
            if !s.is_empty() {
                out.rows.push(TextRequest {
                    slot: u16::try_from(i).unwrap_or(u16::MAX),
                    text: s,
                    font,
                    em_px: em(&t.track, region),
                });
            }
        }
        out
    }

    fn song_list_region(&self) -> Option<Region> {
        self.elements
            .iter()
            .find(|e| matches!(e.kind, Kind::SongList))
            .map(|e| e.region)
    }

    pub fn attach_selection_text(
        &self,
        sel: &mut Selection,
        texts: TextTable,
        rows: TextTable,
    ) -> Result<(), TextTableError> {
        if !self.owns(sel) {
            return Err(TextTableError::Foreign);
        }
        for (expected, got) in [
            (self.text_slots(), texts.len()),
            (self.song_list_slots(), rows.len()),
        ] {
            if got != expected {
                return Err(TextTableError::Len { expected, got });
            }
        }
        sel.text = texts;
        sel.row_text = rows;
        Ok(())
    }

    pub fn attach_selection_bitmap_text(&self, sel: &mut Selection) {
        if !self.owns(sel) {
            return;
        }
        let mut lines = vec![None; self.text_slots()];
        {
            let strings = &sel.strings;
            let chart = strings.chart();
            for e in &self.elements {
                let Kind::Text(i, t) = e.kind else {
                    continue;
                };
                let (Some(font), Some(def)) = (t.bitmap, self.texts.get(i)) else {
                    continue;
                };
                if e.visible.as_ref().and_then(Program::constant) == Some(0) {
                    continue;
                }
                let s = clean(&def.value.resolve_with(&chart, &strings.screen()));
                if let Some(slot) = lines.get_mut(usize::from(t.slot)) {
                    *slot = glyphs::layout(&self.sheet, font, &s);
                }
            }
        }
        sel.bitmap = lines.into_boxed_slice();
        let Some(list) = &self.song_list else {
            return;
        };
        let rows: Vec<_> = sel
            .rows
            .iter()
            .zip(sel.row_strings.iter())
            .map(|(row, s)| {
                let t = row
                    .style
                    .and_then(|s| list.text.get(s.index()))
                    .and_then(Option::as_ref)?;
                let font = t.content.0.bitmap?;
                glyphs::layout(&self.sheet, font, &clean(s))
            })
            .collect();
        sel.row_bitmap = rows.into_boxed_slice();
    }

    pub fn prepare_selection_frame(
        &self,
        sel: &mut Selection,
        now: TimeUs,
        timers: &SelectionTimers,
        app: &AppReadouts,
    ) -> Result<(), BuildError> {
        if self.kind != ScreenKind::Selection {
            return Err(BuildError::Kind);
        }
        if self.owns(sel) {
            sel.prepared = None;
            sel.fill(now, timers, app, &self.whens)?;
            sel.prepared = Some(now);
        }
        Ok(())
    }

    pub fn build_selection(
        &self,
        sel: &mut Selection,
        frame: &SelectionFrame<'_>,
        uvs: &UvTable,
        out: &mut QuadBatch,
    ) -> Result<(), BuildError> {
        if self.kind != ScreenKind::Selection {
            return Err(BuildError::Kind);
        }
        if !self.owns(sel) {
            return Ok(());
        }
        for t in &sel.targets {
            t.set(None);
        }
        for r in &sel.row_hits {
            r.set(None);
        }
        for b in &sel.search {
            b.set(None);
        }
        if uvs.sheet_id() != self.sheet_id || uvs.frames().len() != self.frame_count {
            return Ok(());
        }
        let canvas = self.canvas(frame.target);
        let placement = self.placement(&canvas, frame.layout, Side::Left);
        if sel.prepared.take() != Some(frame.now) {
            sel.fill(frame.now, &frame.timers, &frame.app, &self.whens)?;
        }
        let sel = &*sel;
        let rt = Runtime {
            starts: sel.starts(),
            state: sel.state(),
            text: &sel.text,
            bitmap: &sel.bitmap,
            chart: sel.drawable_chart(),
        };
        let scene = Scene {
            turntable: 0,
            now: frame.now,
            display: frame.now,
            lanes: LaneView::NONE,
            complete: false,
            hidden_enabled: false,
            phase: Phase::Selection {
                sel,
                pointer: frame.pointer,
            },
        };
        self.draw(&rt, &scene, None, uvs, &canvas, &placement, out);
        Ok(())
    }

    #[must_use]
    pub fn hit_at(
        &self,
        sel: &Selection,
        point: [f32; 2],
        target: [u32; 2],
        button: Button,
    ) -> PressHit {
        if !self.owns(sel) {
            return PressHit::NONE;
        }
        let clickable = self.song_list.as_ref().map_or(&[][..], |l| &l.clickable);
        pointer::hit(
            &sel.targets,
            &sel.row_hits,
            &sel.search,
            clickable,
            point,
            target,
            button,
        )
    }

    #[must_use]
    pub fn drag_at(
        &self,
        sel: &Selection,
        point: [f32; 2],
        target: [u32; 2],
    ) -> Option<SliderCommand> {
        if !self.owns(sel) {
            return None;
        }
        pointer::drag(&sel.targets, point, target)
    }

    #[must_use]
    pub fn prepare_result(&self) -> ResultScreen {
        if self.kind != ScreenKind::Result {
            return ResultScreen::inert(self.id);
        }
        ResultScreen::new(
            self.id,
            true,
            self.whens.len(),
            self.text_slots(),
            self.outputs,
        )
    }

    fn owns_result(&self, res: &ResultScreen) -> bool {
        self.kind == ScreenKind::Result
            && res.live
            && res.skin == self.id
            && res.slots() == usize::from(result_timer::BUILTIN) + self.whens.len()
            && res.text.len() == self.text_slots()
    }

    pub fn update_result(
        &self,
        res: &mut ResultScreen,
        view: &ResultView,
        labels: &ResultLabels,
    ) -> Result<(), ResultError> {
        if !self.owns_result(res) {
            return Err(ResultError::Kind);
        }
        res.update(view, labels);
        Ok(())
    }

    #[must_use]
    pub fn result_text_requests(
        &self,
        res: &ResultScreen,
        target: [u32; 2],
        layout: &Layout,
    ) -> Vec<TextRequest> {
        if !self.owns_result(res) {
            return Vec::new();
        }
        self.text_requests_with(&res.strings.chart(), &res.strings.screen(), target, layout)
    }

    pub fn attach_result_text(
        &self,
        res: &mut ResultScreen,
        table: TextTable,
    ) -> Result<(), TextTableError> {
        self.attach_table(self.owns_result(res), &mut res.text, table)
    }

    pub fn attach_result_bitmap_text(&self, res: &mut ResultScreen) {
        if !self.owns_result(res) {
            return;
        }
        res.bitmap = self.bitmap_lines(&res.strings.chart(), &res.strings.screen());
    }

    pub fn prepare_result_frame(
        &self,
        res: &mut ResultScreen,
        now: TimeUs,
        timers: &ResultTimers,
        app: &AppReadouts,
        replay_slots: &[i32; 4],
    ) -> Result<(), BuildError> {
        if self.kind != ScreenKind::Result {
            return Err(BuildError::Kind);
        }
        if self.owns_result(res) {
            res.prepared = None;
            res.fill(now, timers, (app, replay_slots), &self.whens)?;
            res.prepared = Some(now);
        }
        Ok(())
    }

    pub fn build_result(
        &self,
        res: &mut ResultScreen,
        frame: &ResultFrame<'_>,
        uvs: &UvTable,
        out: &mut QuadBatch,
    ) -> Result<(), BuildError> {
        if !self.screen_draws(ScreenKind::Result, self.owns_result(res), uvs)? {
            return Ok(());
        }
        if res.prepared.take() != Some(frame.now) {
            res.fill(
                frame.now,
                &frame.timers,
                (&frame.app, &frame.replay_slots),
                &self.whens,
            )?;
        }
        let res = &*res;
        let rt = Runtime {
            starts: res.starts(),
            state: res.state(),
            text: &res.text,
            bitmap: &res.bitmap,
            chart: Some(res.drawable_chart()),
        };
        let at = (frame.now, frame.target, frame.layout);
        self.draw_screen(&rt, Phase::Result { res }, at, uvs, out);
        Ok(())
    }

    #[must_use]
    pub fn prepare_decision(&self) -> DecisionScreen {
        if self.kind != ScreenKind::Decision {
            return DecisionScreen::inert(self.id);
        }
        DecisionScreen::new(self.id, self.whens.len(), self.text_slots())
    }

    fn owns_decision(&self, dec: &DecisionScreen) -> bool {
        self.kind == ScreenKind::Decision
            && dec.skin == self.id
            && dec.slots() == usize::from(decision_timer::BUILTIN) + self.whens.len()
            && dec.text.len() == self.text_slots()
    }

    pub fn update_decision(
        &self,
        dec: &mut DecisionScreen,
        labels: &ResultLabels,
    ) -> Result<(), DecisionError> {
        if !self.owns_decision(dec) {
            return Err(DecisionError::Kind);
        }
        dec.strings.set(labels);
        Ok(())
    }

    #[must_use]
    pub fn decision_text_requests(
        &self,
        dec: &DecisionScreen,
        target: [u32; 2],
        layout: &Layout,
    ) -> Vec<TextRequest> {
        if !self.owns_decision(dec) {
            return Vec::new();
        }
        self.text_requests(&dec.strings.chart(), target, layout)
    }

    #[must_use]
    pub fn outline_rows(&self, target: [u32; 2], layout: &Layout) -> Vec<(u16, f32)> {
        let (fit, ..) = self.fit(target);
        self.elements
            .iter()
            .filter_map(|e| {
                let Kind::Text(i, t) = e.kind else {
                    return None;
                };
                let hidden = e.visible.as_ref().and_then(Program::constant) == Some(0);
                (!hidden && t.bitmap.is_none() && self.texts.get(i).is_some())
                    .then(|| (t.slot, self.em_px(&e.track, e.region, fit, layout)))
            })
            .collect()
    }

    #[must_use]
    pub fn decision_text_requests_for(
        &self,
        strings: &DecisionStrings,
        target: [u32; 2],
        layout: &Layout,
    ) -> Vec<TextRequest> {
        if self.kind != ScreenKind::Decision {
            return Vec::new();
        }
        self.text_requests(&strings.chart(), target, layout)
    }

    #[must_use]
    pub fn decision_bitmap_lines(&self, strings: &DecisionStrings) -> BitmapLines {
        if self.kind != ScreenKind::Decision {
            return BitmapLines::default();
        }
        BitmapLines::new(self.bitmap_lines(&strings.chart(), &ScreenText::default()))
    }

    pub fn attach_decision_text(
        &self,
        dec: &mut DecisionScreen,
        table: TextTable,
    ) -> Result<(), TextTableError> {
        self.attach_table(self.owns_decision(dec), &mut dec.text, table)
    }

    pub fn attach_decision_bitmap_text(&self, dec: &mut DecisionScreen) {
        if !self.owns_decision(dec) {
            return;
        }
        dec.bitmap = self.bitmap_lines(&dec.strings.chart(), &ScreenText::default());
    }

    pub fn build_decision(
        &self,
        dec: &mut DecisionScreen,
        frame: &DecisionFrame<'_>,
        uvs: &UvTable,
        out: &mut QuadBatch,
    ) -> Result<(), BuildError> {
        if !self.screen_draws(ScreenKind::Decision, self.owns_decision(dec), uvs)? {
            return Ok(());
        }
        dec.fill(frame.now, &frame.timers, &self.whens);
        let dec = &*dec;
        let rt = Runtime {
            starts: dec.starts(),
            state: dec.state(),
            text: &dec.text,
            bitmap: &dec.bitmap,
            chart: None,
        };
        let at = (frame.now, frame.target, frame.layout);
        self.draw_screen(&rt, Phase::Decision, at, uvs, out);
        Ok(())
    }

    pub fn build_decision_with(
        &self,
        dec: &mut DecisionScreen,
        labels: DecisionLabels<'_>,
        frame: &DecisionFrame<'_>,
        uvs: &UvTable,
        out: &mut QuadBatch,
    ) -> Result<(), BuildError> {
        let slots = self.text_slots();
        let fits = labels.text.len() == slots && labels.bitmap.len() == slots;
        if !self.screen_draws(ScreenKind::Decision, fits && self.owns_decision(dec), uvs)? {
            return Ok(());
        }
        dec.fill(frame.now, &frame.timers, &self.whens);
        let dec = &*dec;
        let rt = Runtime {
            starts: dec.starts(),
            state: dec.state(),
            text: labels.text,
            bitmap: labels.bitmap.lines(),
            chart: None,
        };
        let at = (frame.now, frame.target, frame.layout);
        self.draw_screen(&rt, Phase::Decision, at, uvs, out);
        Ok(())
    }

    fn attach_table(
        &self,
        owned: bool,
        text: &mut TextTable,
        table: TextTable,
    ) -> Result<(), TextTableError> {
        if !owned {
            return Err(TextTableError::Foreign);
        }
        let expected = self.text_slots();
        if table.len() != expected {
            return Err(TextTableError::Len {
                expected,
                got: table.len(),
            });
        }
        *text = table;
        Ok(())
    }

    fn screen_draws(
        &self,
        kind: ScreenKind,
        owned: bool,
        uvs: &UvTable,
    ) -> Result<bool, BuildError> {
        if self.kind != kind {
            return Err(BuildError::Kind);
        }
        Ok(owned && uvs.sheet_id() == self.sheet_id && uvs.frames().len() == self.frame_count)
    }

    fn draw_screen(
        &self,
        rt: &Runtime<'_>,
        phase: Phase<'_>,
        at: (TimeUs, [u32; 2], &Layout),
        uvs: &UvTable,
        out: &mut QuadBatch,
    ) {
        let (now, target, layout) = at;
        let canvas = self.canvas(target);
        let placement = self.placement(&canvas, layout, Side::Left);
        let scene = Scene {
            turntable: 0,
            now,
            display: now,
            lanes: LaneView::NONE,
            complete: false,
            hidden_enabled: false,
            phase,
        };
        self.draw(rt, &scene, None, uvs, &canvas, &placement, out);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the build's own state, split once"
    )]
    fn draw(
        &self,
        rt: &Runtime<'_>,
        scene: &Scene<'_>,
        mut bars: Option<&mut BarScratch>,
        uvs: &UvTable,
        canvas: &Canvas,
        placement: &Placement,
        out: &mut QuadBatch,
    ) {
        let state = &rt.state;
        let now = scene.now;
        let texts = rt.text.len() == self.text_slots();
        let bitmaps = rt.bitmap.len() == self.text_slots();
        let lanes = self
            .lanes
            .as_ref()
            .map(|l| l.frame_geometry(scene.lanes, scene.hidden_enabled));
        let play = match scene.phase {
            Phase::Play { play, notes, .. } => Some((play, notes)),
            Phase::Loading { .. }
            | Phase::Selection { .. }
            | Phase::Result { .. }
            | Phase::Decision => None,
        };
        let (sel, pointer) = match scene.phase {
            Phase::Selection { sel, pointer } => (Some(sel), pointer),
            Phase::Play { .. } | Phase::Loading { .. } | Phase::Result { .. } | Phase::Decision => {
                (None, None)
            }
        };
        let record = |slot: usize, t: Target| {
            if let Some(cell) = sel.and_then(|s| s.targets.get(slot)) {
                cell.set(Some(t));
            }
        };
        let region_at = |e: &Element, t: i64, rect: [f32; 4]| {
            e.pointer_region
                .as_ref()
                .and_then(|r| r.sample(t))
                .map_or(rect, |r| r.rect)
        };
        let hovered = |hover: Option<HoverRect>, affine: Affine, rect: [f32; 4]| {
            hover.is_none_or(|h| {
                let scale = affine.scale.map(|s| s * canvas.scale());
                pointer::hovered(h, on_target(canvas, affine, rect), scale, pointer)
            })
        };
        #[cfg(feature = "dev-tools")]
        let mut element = 0_u32;
        for e in &self.elements {
            #[cfg(feature = "dev-tools")]
            {
                out.observe(element);
                element = element.saturating_add(1);
            }
            if let Phase::Loading { gauge, chosen, .. } = scene.phase
                && !e.loading.met(gauge.is_some(), chosen)
            {
                continue;
            }
            if let (Kind::SongList, Some(sel), Some(list)) = (e.kind, sel, &self.song_list) {
                if !placement.region(e.region).visible {
                    continue;
                }
                let Some((t, s)) =
                    sample(rt.starts, now, state, e.slot, e.visible.as_ref(), &e.track)
                else {
                    continue;
                };
                let affine = placement.affine(e.region, e.fill);
                if !hovered(e.hover, affine, region_at(e, t, s.rect)) {
                    #[cfg(feature = "dev-tools")]
                    out.observed(crate::observation::Outcome::PointerOutside);
                    continue;
                }
                let first = match e.press {
                    Some((slot, Press::List { first })) => {
                        let target = canvas.target();
                        record(slot, Target::List { first, target });
                        usize::from(first)
                    }
                    _ => sel.row_hits.len(),
                };
                let d = ListDraw {
                    starts: rt.starts,
                    now,
                    state,
                    rows: &sel.rows,
                    text: &sel.row_text,
                    bitmap: &sel.row_bitmap,
                    uvs,
                    brush: Brush {
                        key: e.key,
                        affine,
                        map: placement.bind(e.bind),
                        pivot: e.pivot,
                        angle: 0.0,
                        color: s.color,
                        native: None,
                        scale: canvas.scale(),
                    },
                    hits: sel.row_hits.get(first..).unwrap_or_default(),
                    origin: canvas.origin(),
                };
                list.draw(&d, out);
                continue;
            }
            if let Kind::Lanes = e.kind {
                let (Some(widget), Some(geometry)) = (&self.lanes, lanes.as_ref()) else {
                    continue;
                };
                if !placement.region(e.region).visible {
                    #[cfg(feature = "dev-tools")]
                    out.observed(crate::observation::Outcome::RegionHidden);
                    continue;
                }
                #[cfg(feature = "dev-tools")]
                out.observed_age(rt.starts.at(e.slot).map(|s| elapsed_us(now, s)));
                let Some((_t, s)) =
                    sample(rt.starts, now, state, e.slot, e.visible.as_ref(), &e.track)
                else {
                    #[cfg(feature = "dev-tools")]
                    out.observed(crate::observation::Outcome::NotSampled);
                    continue;
                };
                #[cfg(feature = "dev-tools")]
                out.observed_time(_t);
                let d = Draw {
                    play,
                    starts: rt.starts,
                    state,
                    now,
                    display: scene.display,
                    view: scene.lanes,
                    frame: geometry,
                    complete: scene.complete,
                    geometry: placement.geometry(),
                    placement,
                    affine: placement.affine(e.region, e.fill),
                    color: s.color,
                    key: e.key,
                    uvs,
                    scale: canvas.scale(),
                };
                widget.draw(&d, bars.as_deref_mut(), out);
                continue;
            }
            if !placement.region(e.region).visible {
                #[cfg(feature = "dev-tools")]
                out.observed(crate::observation::Outcome::RegionHidden);
                continue;
            }
            let paint = match e.kind {
                Kind::CoverPaint(i) => self.cover_paints.get(i),
                _ => None,
            };
            let hidden_off = e.follow.hides(lanes.as_ref());
            if (paint.is_some_and(|p| p.motion == CoverMotion::Hidden) && !scene.hidden_enabled)
                || hidden_off
            {
                #[cfg(feature = "dev-tools")]
                out.observed(crate::observation::Outcome::HiddenOff);
                continue;
            }
            let table = match (e.kind, paint.map(|p| p.image)) {
                (Kind::ImageChoice(i), _) | (_, Some(PaintImage::Choice(i))) => Some(i),
                _ => None,
            };
            let choice = match table {
                Some(i) => {
                    let Some(p) = self.image_choices.get(i).and_then(|c| c.select(state)) else {
                        #[cfg(feature = "dev-tools")]
                        out.observed(crate::observation::Outcome::NoChoice);
                        continue;
                    };
                    #[cfg(feature = "dev-tools")]
                    out.observed_choice(self.image_choices.get(i).and_then(|c| c.index_of(p)));
                    Some(p)
                }
                None => None,
            };
            let track = choice.and_then(|p| p.track.as_ref()).unwrap_or(&e.track);
            #[cfg(feature = "dev-tools")]
            out.observed_age(rt.starts.at(e.slot).map(|s| elapsed_us(now, s)));
            let Some((t, s)) = sample(rt.starts, now, state, e.slot, e.visible.as_ref(), track)
            else {
                #[cfg(feature = "dev-tools")]
                out.observed(crate::observation::Outcome::NotSampled);
                continue;
            };
            #[cfg(feature = "dev-tools")]
            out.observed_time(t);
            let region = e.follow.translate(region_at(e, t, s.rect), lanes.as_ref());
            let (s, chart) = match e.kind {
                Kind::ChartImage(which, _, stretch) => {
                    let Some(c) = rt.chart.and_then(|table| table.get(which)) else {
                        #[cfg(feature = "dev-tools")]
                        out.observed(crate::observation::Outcome::NoChartImage);
                        continue;
                    };
                    let (rect, native) = stretch.place(s.rect, c.native);
                    (Sample { rect, ..s }, Some((c.uv, native)))
                }
                _ => (s, None),
            };
            let affine = placement.affine(e.region, e.fill);
            let search_box = match (e.press, e.kind) {
                (Some((slot, Press::Search { index })), Kind::Text(_, text)) => {
                    let rect = on_target(canvas, affine, pointer::input_box(text.align, region));
                    if let Some(cell) = sel.and_then(|s| s.search.get(usize::from(index))) {
                        cell.set(Some(SearchBounds {
                            rect,
                            target: canvas.target(),
                        }));
                    }
                    Some((slot, index, rect))
                }
                _ => None,
            };
            let map = placement.bind(e.bind);
            let (rect, trim) = match paint {
                Some(p) => {
                    let [x, y, w, h] = s.rect;
                    let g = lanes.as_ref();
                    let progress = state
                        .fields
                        .get(usize::from(field::TIME_PROGRESS_PPM))
                        .copied()
                        .unwrap_or(0);
                    let [dx, slide] =
                        match p.slider_offset(scene.lanes, progress, state.fields, field::COUNT) {
                            Ok(d) => d,
                            Err(_why) => {
                                #[cfg(feature = "dev-tools")]
                                out.observed(match _why {
                                    crate::widget::cover_paint::SlideStop::NoValue => {
                                        crate::observation::Outcome::NoValue
                                    }
                                    crate::widget::cover_paint::SlideStop::Beyond => {
                                        crate::observation::Outcome::SlideBeyond
                                    }
                                });
                                continue;
                            }
                        };
                    let dy = e.follow.dy(g) + p.motion_dy(g) + slide;
                    let gate = match &p.gate {
                        Some(gate) => match gate.sample(t) {
                            Some(gs) => gs.rect,
                            None => {
                                #[cfg(feature = "dev-tools")]
                                out.observed(crate::observation::Outcome::GateNotSampled);
                                continue;
                            }
                        },
                        None => s.rect,
                    };
                    let clip = match p.outcome(gate, dy, g, map, affine) {
                        TrimOutcome::Suppressed => {
                            #[cfg(feature = "dev-tools")]
                            out.observed(crate::observation::Outcome::TrimSuppressed);
                            continue;
                        }
                        TrimOutcome::Unclipped => None,
                        TrimOutcome::Clipped(c) => Some(c),
                    };
                    (
                        [f32_of(f64::from(x) + dx), f32_of(f64::from(y) + dy), w, h],
                        clip,
                    )
                }
                None => (e.follow.translate(s.rect, lanes.as_ref()), None),
            };
            if !hovered(e.hover, affine, region) {
                #[cfg(feature = "dev-tools")]
                out.observed(crate::observation::Outcome::PointerOutside);
                continue;
            }
            let turn = match e.kind {
                Kind::Text(..) => 0.0,
                _ => e.angle.degrees(scene.turntable),
            };
            let brush = Brush {
                key: e.key,
                affine,
                map,
                pivot: e.pivot,
                angle: radians(s.angle + turn),
                color: s.color,
                native: match chart {
                    Some((_, native)) => native,
                    None => choice.map_or(e.native, |p| p.native),
                },
                scale: canvas.scale(),
            };
            let at = Frame {
                starts: rt.starts,
                now,
                uvs,
            };
            match e.kind {
                Kind::Image(_) | Kind::ImageChoice(_) | Kind::CoverPaint(_) => {
                    let image = match (choice, e.kind, paint.map(|p| p.image)) {
                        (Some(p), ..) => Some(p.image),
                        (None, Kind::Image(image), _)
                        | (None, _, Some(PaintImage::Image(image))) => Some(image),
                        _ => None,
                    };
                    if let Some(image) = image
                        && let Some(f) = image.frame(rt.starts, now, uvs)
                    {
                        brush.push_clipped(out, rect, f, image.filter, trim);
                        if let Some((slot, Press::Action(def))) = e.press {
                            record(
                                slot,
                                Target::Action {
                                    rect: on_target(canvas, affine, region),
                                    def,
                                    target: canvas.target(),
                                },
                            );
                        }
                    }
                }
                Kind::ChartImage(_, filter, _) => {
                    if let Some((uv, _)) = chart {
                        brush.push_clipped(out, rect, uv, filter, trim);
                    }
                }
                Kind::Bga(stretch) => {
                    const NO_SHOWS: crate::movie::MovieShows =
                        [crate::movie::MovieShow::Nothing; crate::movie::SLOTS];
                    let (show, table, pictures, media) = match scene.phase {
                        Phase::Play { play, .. } => play.bga_frame(),
                        _ => (
                            crate::play::bga::Show::Placeholder,
                            &crate::bga::NO_TABLE,
                            false,
                            crate::play::bga::Media {
                                videos: None,
                                shows: &NO_SHOWS,
                            },
                        ),
                    };
                    let parts = crate::play::bga::Parts {
                        show,
                        table,
                        pictures,
                        media,
                        stretch,
                        scale: canvas.scale(),
                    };
                    parts.draw(out, &brush, rect, trim);
                }
                Kind::Movie(slot, stretch) => {
                    let shows = match (play, sel, scene.phase) {
                        (Some((play, _)), _, _) => Some(play.movies()),
                        (None, Some(sel), _) => Some(sel.movies()),
                        (None, None, Phase::Loading { movies, .. }) => Some(movies),
                        (None, None, _) => None,
                    };
                    match shows.and_then(|m| m.get(usize::from(slot))) {
                        Some(&crate::movie::MovieShow::Frame {
                            uv,
                            layer,
                            size,
                            bt601,
                            full,
                            chroma,
                        }) => {
                            let f = crate::FrameUv { uv, layer };
                            let (r, f, native) = stretch.place(rect, size, f, canvas.scale());
                            let b = Brush { native, ..brush };
                            out.push_movie(usize::from(slot), |out| {
                                let sampling = crate::quad::MovieSampling::new(bt601, full, chroma);
                                b.push_clipped(out, r, f, Filter::Movie { sampling }, trim);
                            });
                        }
                        Some(crate::movie::MovieShow::Lost) => {
                            let black = Brush {
                                key: RunKey {
                                    blend: Blend::Alpha,
                                    ..brush.key
                                },
                                color: [0.0, 0.0, 0.0, 1.0],
                                ..brush
                            };
                            black.push_clipped(out, rect, crate::bga::SOLID, Filter::Linear, trim);
                        }
                        Some(crate::movie::MovieShow::Nothing) | None => {}
                    }
                }
                Kind::Number(i) => {
                    if let Some(n) = self.numbers.get(i) {
                        let v = n.value.eval(state);
                        #[cfg(feature = "dev-tools")]
                        out.observed_value(i64::from(v));
                        let reserved = v == i32::MIN || v == i32::MAX;
                        if !reserved {
                            n.digits.draw(v, rect, &brush, &at, out);
                        }
                    }
                }
                Kind::Gauge(i) => {
                    if let Some(g) = self.gauges.get(i) {
                        let shown = match scene.phase {
                            Phase::Play {
                                play,
                                gauges,
                                shown,
                                ..
                            } => Shown::of(gauges, play.gauge_desc(shown), shown),
                            Phase::Loading { gauge, .. } => gauge.map(|g| Shown {
                                look: g.look,
                                max: g.max,
                                border: g.border,
                                value: g.start,
                            }),
                            Phase::Selection { .. } | Phase::Result { .. } | Phase::Decision => {
                                None
                            }
                        };
                        let d = GaugeDraw { at, shown, t };
                        g.draw(&d, rect, &brush, out);
                    }
                }
                Kind::Judge(i) => {
                    if let (Some(j), Some((play, _))) = (self.judges.get(i), play) {
                        let d = JudgeDraw {
                            at,
                            grade: play.judge(),
                            state,
                            affine,
                            map: brush.map,
                            lanes: lanes.as_ref(),
                            color: s.color,
                            clip: e.key.clip,
                            scale: canvas.scale(),
                        };
                        j.draw(&d, out);
                    }
                }
                Kind::Text(_, t) => {
                    if let Some((slot, index, rect)) = search_box {
                        record(
                            slot,
                            Target::Search {
                                rect,
                                index,
                                target: canvas.target(),
                            },
                        );
                    }
                    if t.bitmap.is_some() {
                        if let Some(Some(line)) =
                            rt.bitmap.get(usize::from(t.slot)).filter(|_| bitmaps)
                        {
                            t.draw_glyphs(line, rect, &brush, uvs, out);
                        }
                    } else if let Some(image) = rt.text.get(t.slot).filter(|_| texts) {
                        t.draw(image, rect, &brush, out);
                    }
                }
                Kind::RatioBar(i, hit) => {
                    if let Some(b) = self.ratio_bars.get(i) {
                        let image = b.image;
                        let b = &b.def;
                        let value = match (b.source, scene.phase) {
                            (RatioSource::ListPosition, Phase::Selection { sel, .. }) => {
                                sel.position
                            }
                            (RatioSource::ExRate, Phase::Selection { sel, .. }) => sel.ex_rate,
                            (RatioSource::JudgeRate(k), Phase::Selection { sel, .. }) => {
                                sel.judge_rates.get(usize::from(k)).copied().flatten()
                            }
                            (RatioSource::ComboRate, Phase::Selection { sel, .. }) => {
                                sel.combo_rate
                            }
                            (RatioSource::SystemVolume, Phase::Selection { sel, .. }) => {
                                sel.system_volume
                            }
                            (RatioSource::KeyVolume, Phase::Selection { sel, .. }) => {
                                sel.key_volume
                            }
                            (RatioSource::BackgroundVolume, Phase::Selection { sel, .. }) => {
                                sel.background_volume
                            }
                            (RatioSource::Score(r), Phase::Play { play, .. }) => {
                                play.score_ratio(r)
                            }
                            (RatioSource::Score(r), Phase::Loading { loading, .. }) => {
                                loading.score_ratio(r)
                            }
                            (
                                RatioSource::LoadProgress | RatioSource::SongProgress,
                                Phase::Play { .. } | Phase::Loading { .. },
                            ) => b.source.field().and_then(|(slot, full)| {
                                let v = state.fields.get(usize::from(slot))?;
                                crate::selection::Ratio::new(u64::try_from(*v).ok()?, full)
                            }),
                            _ => None,
                        };
                        if let Some(v) = value {
                            draw_ratio(b, image, v, rect, &brush, &at, out);
                            if let (
                                Some(slot),
                                RatioForm::Slider {
                                    direction, range, ..
                                },
                            ) = (hit, b.form)
                            {
                                let [sx, sy] = affine.scale;
                                let axis = match direction {
                                    SliderDirection::Up | SliderDirection::Down => sy,
                                    SliderDirection::Right | SliderDirection::Left => sx,
                                } * canvas.scale();
                                #[expect(
                                    clippy::cast_precision_loss,
                                    reason = "a checked range's terms are at most 2^28, exact"
                                )]
                                let range = f32_of(
                                    range.numerator as f64 * f64::from(axis)
                                        / range.denominator as f64,
                                );
                                record(
                                    slot,
                                    Target::Slider(Hit {
                                        source: b.source,
                                        direction,
                                        rect: on_target(canvas, affine, rect),
                                        range,
                                        scale: axis,
                                        target: canvas.target(),
                                    }),
                                );
                            }
                        }
                    }
                }
                Kind::JudgeGraph(i) => {
                    let notes = self
                        .judge_graphs
                        .get(i)
                        .is_some_and(|g| g.def.kind == JudgeGraphKind::Notes);
                    let data = match scene.phase {
                        Phase::Result { res } => Some(GraphData::Timelines(res.timelines())),
                        Phase::Play { play, .. } if notes => play
                            .notes_graph(now)
                            .map(|(bins, cursors)| GraphData::Notes { bins, cursors }),
                        Phase::Play {
                            play, judgments, ..
                        } => judgments.zip(play.judgment_graph(now)).map(
                            |(bins, (notes, cursors))| GraphData::Live {
                                bins,
                                notes,
                                cursors,
                            },
                        ),
                        Phase::Selection { sel, .. } => sel
                            .notes_graph()
                            .map(|(bins, cursors)| GraphData::Notes { bins, cursors }),
                        Phase::Loading { .. } | Phase::Decision => None,
                    };
                    if let (Some(g), Some(data)) = (self.judge_graphs.get(i), data) {
                        let screen = match scene.phase {
                            Phase::Play { .. } => play_screen_elapsed(rt.starts, now),
                            _ => screen_elapsed(rt.starts, now),
                        };
                        let d = GraphDraw { at, data, screen };
                        g.draw(&d, rect, &brush, out);
                    }
                }
                Kind::BpmGraph(i, slot) => {
                    let drawn = match scene.phase {
                        Phase::Play { play, .. } => play
                            .bpm_raster(slot)
                            .map(|r| (r, play_screen_elapsed(rt.starts, now))),
                        Phase::Selection { sel, .. } => sel
                            .bpm_raster(slot)
                            .map(|r| (r, screen_elapsed(rt.starts, now))),
                        Phase::Loading { .. } | Phase::Result { .. } | Phase::Decision => None,
                    };
                    if let (Some(g), Some((raster, screen))) = (self.bpm_graphs.get(i), drawn) {
                        let d = BpmDraw { at, raster, screen };
                        g.draw(&d, rect, &brush, out);
                    }
                }
                Kind::TimingVisualizer(i, slot) => {
                    if let (Some(v), Phase::Play { play, offsets, .. }) =
                        (self.timing_visualizers.get(i), scene.phase)
                        && let Some(band) = play.timing_band(slot)
                    {
                        let d = TimingDraw { at, band, offsets };
                        v.draw(&d, rect, &brush, out);
                    }
                }
                Kind::HitError(i, slot) => {
                    if let (Some(v), Phase::Play { play, .. }) =
                        (self.hit_errors.get(i), scene.phase)
                        && let Some(state) = play.hit_error(slot)
                    {
                        let d = HitErrorDraw { at, state };
                        v.draw(&d, rect, &brush, out);
                    }
                }
                Kind::GaugeGraph(i) => {
                    if let (Some(g), Phase::Result { res }) =
                        (self.gauge_graphs.get(i), scene.phase)
                    {
                        let d = GaugeGraphDraw {
                            at,
                            gauge: res.gauge(),
                            screen: screen_elapsed(rt.starts, now),
                        };
                        g.draw(&d, rect, &brush, out);
                    }
                }
                Kind::TimingGraph(i) => {
                    if let (Some(g), Phase::Result { res }) =
                        (self.timing_graphs.get(i), scene.phase)
                    {
                        let d = TimingGraphDraw {
                            at,
                            deviations: res.deviations(),
                            timing: res.timing(),
                            areas: res.areas(),
                            ready: res.ready(),
                        };
                        g.draw(&d, rect, &brush, out);
                    }
                }
                Kind::Lanes | Kind::SongList => {}
            }
        }
        #[cfg(feature = "dev-tools")]
        out.end_observations();
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn element_text(&self, element: u32, chart: &ChartText<'_>) -> Option<String> {
        let e = self.elements.get(usize::try_from(element).ok()?)?;
        let Kind::Text(i, _) = e.kind else {
            return None;
        };
        let def = self.texts.get(i)?;
        Some(text::clean(&def.value.resolve(chart)))
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn element_count(&self) -> usize {
        self.elements.len()
    }
}

fn play_screen_elapsed(starts: Starts<'_>, now: TimeUs) -> Option<i64> {
    starts
        .at(usize::from(crate::play::schema::timer::SCREEN))
        .map(|at| elapsed_us(now, at))
}

fn screen_elapsed(starts: Starts<'_>, now: TimeUs) -> Option<i64> {
    starts
        .at(usize::from(result_timer::SCREEN))
        .map(|at| elapsed_us(now, at))
}

fn check_slider_outputs(paints: &[CoverPaintDef], signature: &[OutTy]) -> Result<(), LoadError> {
    let mut taken = vec![false; signature.len()];
    for (paint, p) in paints.iter().enumerate() {
        let Some(crate::Slider {
            rate: SliderRate::Program(k),
            ..
        }) = p.slider
        else {
            continue;
        };
        let k = usize::from(k);
        let fresh = signature.get(k) == Some(&OutTy::Float)
            && taken
                .get_mut(k)
                .is_some_and(|t| !std::mem::replace(t, true));
        if !fresh {
            return Err(LoadError::SliderOutput { paint });
        }
    }
    Ok(())
}

fn check_outputs(
    program: &Program,
    base: usize,
    signature: &[OutTy],
    when: bool,
) -> Result<(), LoadError> {
    for (slot, out) in program.loads() {
        let Some(at) = usize::from(slot).checked_sub(base) else {
            continue;
        };
        let want = signature.get(at / 2).ok_or(LoadError::OutputRead)?;
        let ok = at % 2 == 1;
        let matches = match out {
            _ if *want == OutTy::Timer => false,
            _ if *want == OutTy::Float && !ok => false,
            Some((ty, o)) => o == ok && (ok || ty == *want),
            None => false,
        };
        if when || !matches {
            return Err(LoadError::OutputRead);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::radians;

    #[test]
    fn hidden_bitmap_text_is_not_laid_out() {
        use crate::{
            Align, Anchor, Attempt, Blend, ChartText, Ease, ElementDef, End, Fit, FontRef, KeyDef,
            Overflow, PLAY, Place, PlayContext, Region, RegionDef, Root, Scope, SheetBuilder, Side,
            Skin, SkinDef, Source, TextDef, TextValue, TimerRef, Track, Ty, WidgetDefs, compile,
            timer,
        };
        use bms_model::{ChartBuilder, TimeUs};

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("f.fnt"),
            "info face=\"t\" size=10 padding=0,0,0,0\n\
             common lineHeight=12 base=10 scaleW=8 scaleH=8 pages=1\n\
             page id=0 file=\"f.png\"\n\
             char id=65 x=0 y=0 width=4 height=4 xoffset=0 yoffset=0 xadvance=5 page=0\n",
        )
        .unwrap();
        image::RgbaImage::from_pixel(8, 8, image::Rgba([255; 4]))
            .save_with_format(dir.path().join("f.png"), image::ImageFormat::Png)
            .unwrap();
        let mut b = SheetBuilder::new(&Root::new(dir.path()).unwrap());
        let f = b.admit_fnt("f.fnt", &mut |_| Ok(()), &|| false).unwrap();
        b.add_bitmap_font(f, &[]).unwrap();
        let mut props = [None; 9];
        props[..4].copy_from_slice(&[Some(0), Some(0), Some(100), Some(10)]);
        let track = Track::new(
            &[KeyDef {
                at: TimeUs(0),
                props,
            }],
            Ease::Linear,
            End::Hold,
        )
        .unwrap();
        let element = |i: u32, visible: &str| ElementDef {
            source: Source::Text(i),
            track: track.clone(),
            timer: TimerRef::Builtin(timer::READY),
            visible: Some(compile(visible, &Scope::new(&PLAY), Ty::Bool).unwrap()),
            blend: Blend::Alpha,
            clip: None,
            place: Place::SCREEN,
        };
        let text = TextDef {
            value: TextValue::Literal("A".into()),
            font: FontRef::Bitmap(0),
            align: Align::Left,
            overflow: Overflow::Spill,
        };
        let skin = Skin::new(SkinDef {
            fit: Fit::Adapt,
            regions: [RegionDef {
                anchor: Anchor::TopLeft,
                optional: false,
            }; Region::COUNT],
            whens: Vec::new(),
            sheet: b.finish(),
            lanes: None,
            elements: vec![element(0, "true"), element(1, "false")],
            widgets: WidgetDefs {
                texts: vec![text.clone(), text],
                ..WidgetDefs::default()
            },
            bomb_up_to: None,
            close: None,
            loadend: None,
            present: None,
        })
        .unwrap();
        let chart = ChartBuilder::new(150_000).build().unwrap();
        let ctx = PlayContext {
            meta: crate::ChartMetadata::UNKNOWN,
            autoplay: false,
            gauges: &[],
            attempt: Attempt::Full {
                lead_in: TimeUs(0),
                finish: TimeUs(i64::MAX),
            },
            empty_poor_breaks_combo: false,
            empty_poor_counted: false,
            scratch: Side::Left,
            ln_mode: bms_model::LnMode::Ln,
            last_note_end: TimeUs(0),
            bpm_range: None,
            bpm_whole_change: None,
            play_level: None,
            score: crate::PlayScore::NONE,
            bga_shown: true,
            lane_option: 0,
            lane_assist: crate::LaneAssist::OFF,
            replay: false,
        };
        let mut play = skin.prepare(&chart, &ctx).unwrap();
        skin.attach_bitmap_text(&mut play, &ChartText::default());
        let laid: Vec<bool> = play.bitmap().iter().map(Option::is_some).collect();
        assert_eq!(laid, [true, false]);
    }

    #[test]
    fn angles_reduce_into_one_turn() {
        assert_eq!(radians(0.0), 0.0);
        assert_eq!(radians(360.0), 0.0);
        // Just below a whole turn rounds to 2π in f32; it reads 0.
        assert_eq!(radians(-1e-6), 0.0);
        assert!(radians(359.0) < std::f32::consts::TAU);
    }
}
