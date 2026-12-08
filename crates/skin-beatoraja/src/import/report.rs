use std::fmt;

use crate::limits::MAX_NOTES;
use crate::tree::{Arena, BOM};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteLoc {
    pub source: u16,
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Dropped,
    Deviation,
    Ignored,
    Fallback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteFallback {
    Tap,
    Long,
    Mine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartWhy {
    Missing,
    Null,
    NotArray,
    Length { len: u32, need: u32 },
    NullEntry { index: u32 },
    BadEntry { index: u32 },
    MissingSize { lane: u8 },
}

impl fmt::Display for PartWhy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("missing"),
            Self::Null => f.write_str("null"),
            Self::NotArray => f.write_str("not an array"),
            Self::Length { len, need } => write!(f, "{len} entries where {need} are needed"),
            Self::NullEntry { index } => write!(f, "entry {index} is null"),
            Self::BadEntry { index } => write!(f, "entry {index} is not an id"),
            Self::MissingSize { lane } => {
                write!(f, "lane {lane}'s tap has no image and no `size`")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
    Image,
    ImageSet,
    Value,
    FloatValue,
    Text,
    Slider,
    Graph,
    GaugeGraph,
    JudgeGraph,
    BpmGraph,
    HitErrorVisualizer,
    TimingVisualizer,
    TimingDistribution,
    Gauge,
    Note,
    HiddenCover,
    LiftCover,
    Practice,
    Bga,
    Judge,
    PmChara,
    SongList,
    System,
    Movie,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyKind {
    Integer,
    String,
    Boolean,
    ImageIndex,
    Slider,
    Graph,
    Event,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackWhy {
    NegativeStart,
    FallbackToFirst,
    Limits,
    NeverDrawn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerWhy {
    Unsupported(i32),
    Unset(i32),
    Script,
    Custom(i32),
    CustomBuiltin(i32),
    Untimed,
    Cycle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviationId {
    D1,
    D2,
    D3,
    D4,
    D5,
    D6,
    D8,
    D9(LaneApprox),
    D10,
    D12,
    D13,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneApprox {
    TopCrop,
    Dst2,
    Expansion,
    LnBody,
    BarLine,
    HiddenDisable,
    CoverMotion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteKind {
    Unsupported {
        object: Object,
    },
    UnsupportedProperty {
        kind: PropertyKind,
        id: Option<i32>,
    },
    Unavailable {
        kind: PropertyKind,
        id: i32,
    },
    UnsupportedField {
        field: &'static str,
    },
    UndefinedOp(i32),
    UndefinedObject,
    UndefinedSource,
    Blend(i32),
    Stretch(i32),
    RuntimeOffset(i32),
    OffsetAlpha,
    Track(TrackWhy),
    Timer(TimerWhy),
    Deviation(DeviationId),
    MissingAsset,
    OverCap {
        cap: &'static str,
    },
    CellTooLarge {
        w: u32,
        h: u32,
    },
    SourceRect,
    BitmapFont(skin_model::FntError),
    Ignored {
        field: &'static str,
    },
    SubtractBlend,
    ScalarOp,
    NotePart {
        field: &'static str,
        why: PartWhy,
    },
    ColourClamped,
    NotePartFallback {
        field: &'static str,
        lane: u8,
        paint: NoteFallback,
    },
    OutroClamped {
        declared_ms: i32,
    },
    DecisionClamped {
        field: &'static str,
        declared_ms: i32,
    },
    LineWidthClamped {
        declared: i32,
    },
    InvalidColour {
        field: &'static str,
    },
    Callback {
        field: &'static str,
        why: crate::lua::Unsupported,
    },
    Schedule {
        field: &'static str,
        why: ScheduleWhy,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleWhy {
    MayBeRemoved,
    Availability,
}

impl fmt::Display for NoteKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported { object } => write!(f, "an unsupported {object:?}"),
            Self::UnsupportedProperty { kind, id: Some(id) } => {
                write!(f, "an unsupported {kind:?} property {id}")
            }
            Self::UnsupportedProperty { kind, id: None } => {
                write!(f, "an unsupported or script {kind:?} property")
            }
            Self::Unavailable { kind, id } => {
                write!(
                    f,
                    "{kind:?} property {id}, unavailable until its native bridge"
                )
            }
            Self::UnsupportedField { field } => write!(f, "an unsupported `{field}`"),
            Self::UndefinedOp(id) => write!(f, "an undefined condition {id}"),
            Self::UndefinedObject => f.write_str("no object of this id"),
            Self::UndefinedSource => f.write_str("no source of this id"),
            Self::Blend(b) => write!(f, "an unsupported blend {b}"),
            Self::Stretch(s) => write!(f, "an unsupported stretch {s}"),
            Self::RuntimeOffset(id) => write!(f, "a run-time offset {id}"),
            Self::OffsetAlpha => {
                f.write_str("an alpha offset (HIDDEN+'s offset 5 among them) on animated colour")
            }
            Self::Track(why) => write!(f, "an unsupported track ({why:?})"),
            Self::Timer(why) => write!(f, "an unsupported timer ({why:?})"),
            Self::Deviation(d) => write!(f, "deviation {d:?}"),
            Self::MissingAsset => f.write_str("a missing or unreadable file"),
            Self::OverCap { cap } => write!(f, "a file over the {cap} cap"),
            Self::CellTooLarge { w, h } => {
                write!(f, "a frame of {w}×{h} with its gutter does not fit a page")
            }
            Self::SourceRect => f.write_str("a mirrored or out-of-file source rectangle"),
            Self::BitmapFont(e) => write!(f, "a bitmap font refused ({e})"),
            Self::Ignored { field } => write!(f, "`{field}` ignored"),
            Self::SubtractBlend => f.write_str("blend 3 drawn additive"),
            Self::ScalarOp => f.write_str("a Lua `op` that is not a table, read as no condition"),
            Self::NotePart { field, why } => write!(f, "note part `{field}`: {why}"),
            Self::ColourClamped => f.write_str("a colour channel outside 0 to 255, clamped"),
            Self::OutroClamped { declared_ms } => write!(
                f,
                "a fade-out of {declared_ms} ms, honoured for {} ms",
                skin_model::MAX_RESULT_OUTRO.0 / 1_000
            ),
            Self::DecisionClamped { field, declared_ms } => write!(
                f,
                "a `{field}` of {declared_ms} ms, honoured for {} ms",
                skin_model::MAX_DECISION_PHASE.0 / 1_000
            ),
            Self::LineWidthClamped { declared } => write!(
                f,
                "a `lineWidth` of {declared} texels, drawn at {}",
                skin_model::MAX_BPM_LINE_WIDTH
            ),
            Self::Callback { field, why } => {
                write!(f, "a callback in `{field}` replaced by its constant: {why}")
            }
            Self::Schedule { field, why } => match why {
                ScheduleWhy::MayBeRemoved => write!(
                    f,
                    "a program callback in `{field}` run where the source may have removed its object"
                ),
                ScheduleWhy::Availability => write!(
                    f,
                    "a program callback in `{field}` skipped while its selector has no value"
                ),
            },
            Self::InvalidColour { field } => {
                write!(
                    f,
                    "a colour in `{field}` that does not parse, drawn opaque red"
                )
            }
            Self::NotePartFallback { field, lane, paint } => {
                write!(
                    f,
                    "`{field}` names no image on lane {lane}: {paint:?} fallback paint"
                )
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note {
    pub at: Option<NoteLoc>,
    pub severity: Severity,
    pub kind: NoteKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    Configured,
    Default,
    First,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileChoice {
    pub choice: u16,
    pub candidate: Option<u16>,
    pub rule: Rule,
    pub ambiguous: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub elements: u32,
    pub keys: u32,
    pub grade_anchor_keys: u32,
    pub ops: u32,
    pub whens: u32,
    pub images: u32,
    pub frames: u32,
    pub file_attempts: u32,
    pub files: u32,
    pub fonts: u32,
    pub glyphs: u32,
    pub kernings: u32,
    pub texts: u32,
    pub widget_quads: u32,
    pub choice_refs: u32,
    pub notes: u32,
    pub bar_groups: u32,
    pub note_fallbacks: u32,
    pub resolved_digit_offsets: u32,
    pub digit_offsets: u32,
    pub placements: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub sources: Vec<String>,
    pub files: Vec<FileChoice>,
    pub notes: Vec<Note>,
    pub suppressed: u32,
    pub usage: Usage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Span {
    pub(crate) file: u16,
    pub(crate) offset: u32,
}

impl Span {
    pub(crate) fn of(arena: &Arena, id: u32) -> Self {
        let n = arena.node(id);
        Self {
            file: n.file,
            offset: n.start,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Notes {
    pub(crate) list: Vec<(Option<Span>, Severity, NoteKind)>,
    pub(crate) suppressed: u32,
    #[cfg(feature = "dev-tools")]
    pub(crate) dropped: u32,
    #[cfg(feature = "dev-tools")]
    pub(crate) ignored: u32,
}

impl Notes {
    pub(crate) fn push(&mut self, at: Option<Span>, severity: Severity, kind: NoteKind) {
        #[cfg(feature = "dev-tools")]
        match severity {
            Severity::Dropped => self.dropped = self.dropped.saturating_add(1),
            Severity::Ignored => self.ignored = self.ignored.saturating_add(1),
            _ => {}
        }
        if self.list.len() < MAX_NOTES {
            self.list.push((at, severity, kind));
        } else {
            self.suppressed = self.suppressed.saturating_add(1);
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static WALKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub(crate) fn locate(arena: &Arena, notes: &[(Option<Span>, Severity, NoteKind)]) -> Vec<Note> {
    let mut order: Vec<(Span, u32)> = notes
        .iter()
        .zip(0_u32..)
        .filter_map(|((at, ..), i)| at.map(|s| (s, i)))
        .collect();
    order.sort_unstable();
    let mut locs: Vec<Option<NoteLoc>> = vec![None; notes.len()];
    let mut cursor: Option<(u16, usize, u32, u32)> = None;
    for (span, i) in order {
        if let Some((source, line, col)) = arena.lua_loc(span.file, span.offset) {
            if let Some(slot) = usize::try_from(i).ok().and_then(|i| locs.get_mut(i)) {
                *slot = Some(NoteLoc { source, line, col });
            }
            continue;
        }
        let Some(text) = arena.files.get(usize::from(span.file)) else {
            continue;
        };
        let bytes = &text.bytes;
        let (mut pos, mut line, mut col) = match cursor {
            Some((file, pos, line, col)) if file == span.file => (pos, line, col),
            _ => {
                let start = if bytes.starts_with(BOM) { BOM.len() } else { 0 };
                (start, 1, 1)
            }
        };
        let end = usize::try_from(span.offset)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        let walked = bytes.get(pos..end).unwrap_or_default();
        #[cfg(test)]
        WALKED.with(|w| w.set(w.get() + walked.len() as u64));
        for &b in walked {
            if b == b'\n' {
                line += 1;
                col = 1;
            } else if b & 0xC0 != 0x80 {
                col += 1;
            }
        }
        pos = pos.max(end);
        cursor = Some((span.file, pos, line, col));
        if let Some(slot) = usize::try_from(i).ok().and_then(|i| locs.get_mut(i)) {
            *slot = Some(NoteLoc {
                source: arena.source_of(span.file),
                line,
                col,
            });
        }
    }
    notes
        .iter()
        .zip(locs)
        .map(|(&(_, severity, kind), at)| Note { at, severity, kind })
        .collect()
}
