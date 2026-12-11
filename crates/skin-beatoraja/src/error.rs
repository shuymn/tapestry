use std::fmt;

use skin_model::{CompileError, ImageError, LoadError, RootError, ScreenKind};

use crate::import::{CriticalPart, EssentialPart, ImportLimit, NoteKind, Object, table_name};
use crate::lua::LuaWhy;

use crate::limits::{
    MAX_DEPTH, MAX_EXPANDED, MAX_FILE_BYTES, MAX_FILE_CHOICES, MAX_INCLUDE_DEPTH,
    MAX_INCLUDE_PARSES, MAX_INPUT_BYTES, MAX_LIST_ENTRIES, MAX_NODES, MAX_OFFSETS,
    MAX_OPTION_ITEMS, MAX_OPTIONS, MAX_RESOLVED_DIGIT_OFFSETS, MAX_STRING_BYTES,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loc {
    pub file: String,
    pub line: u32,
    pub col: u32,
}

impl fmt::Display for Loc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.col)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    InvalidUtf8,
    Unexpected,
    UnexpectedEnd,
    UnterminatedString,
    UnterminatedComment,
    InvalidEscape,
    LoneSurrogate,
    ExpectedColon,
    ExpectedSeparator,
    MismatchedClose,
    TrailingContent,
}

impl fmt::Display for Syntax {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidUtf8 => "the file is not UTF-8",
            Self::Unexpected => "unexpected character",
            Self::UnexpectedEnd => "unexpected end of the file",
            Self::UnterminatedString => "a string with no closing quote",
            Self::UnterminatedComment => "a comment with no closing */",
            Self::InvalidEscape => "an invalid escape",
            Self::LoneSurrogate => "half a surrogate pair",
            Self::ExpectedColon => "a name with no colon after it",
            Self::ExpectedSeparator => "two values on one line with no comma between them",
            Self::MismatchedClose => "a closing bracket of the wrong kind",
            Self::TrailingContent => "content after the root value",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputLimit {
    FileBytes,
    InputBytes,
    Depth,
    Nodes,
    StringBytes,
    DecodedBytes,
    Expanded,
    IncludeDepth,
    IncludeParses,
    ListEntries,
    Options,
    OptionItems,
    FileChoices,
    Offsets,
    DigitOffsets,
}

impl fmt::Display for InputLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FileBytes => write!(f, "a definition file over {MAX_FILE_BYTES} bytes"),
            Self::InputBytes => write!(f, "definition files over {MAX_INPUT_BYTES} bytes in all"),
            Self::Depth => write!(f, "nesting deeper than {MAX_DEPTH}"),
            Self::Nodes => write!(f, "more than {MAX_NODES} values"),
            Self::StringBytes => write!(f, "a string over {MAX_STRING_BYTES} bytes"),
            Self::DecodedBytes => f.write_str("too many bytes of decoded strings"),
            Self::Expanded => write!(f, "more than {MAX_EXPANDED} expanded values"),
            Self::IncludeDepth => write!(f, "includes nested deeper than {MAX_INCLUDE_DEPTH}"),
            Self::IncludeParses => write!(f, "more than {MAX_INCLUDE_PARSES} included files"),
            Self::ListEntries => write!(f, "more than {MAX_LIST_ENTRIES} folder entries"),
            Self::Options => write!(f, "more than {MAX_OPTIONS} options"),
            Self::OptionItems => write!(f, "more than {MAX_OPTION_ITEMS} option items"),
            Self::FileChoices => write!(f, "more than {MAX_FILE_CHOICES} file choices"),
            Self::Offsets => write!(f, "more than {MAX_OFFSETS} offsets"),
            Self::DigitOffsets => {
                write!(
                    f,
                    "more than {MAX_RESOLVED_DIGIT_OFFSETS} digit offset rows"
                )
            }
        }
    }
}

#[derive(Debug)]
pub enum ImportError {
    Read {
        at: Option<Loc>,
        name: String,
        source: RootError,
    },
    Syntax {
        at: Loc,
        what: Syntax,
    },
    Input {
        at: Option<Loc>,
        limit: InputLimit,
    },
    IncludeCycle {
        at: Loc,
        chain: Vec<String>,
    },
    IncludeWildcard {
        at: Loc,
    },
    Pattern {
        at: Loc,
    },
    Type {
        at: Loc,
        field: &'static str,
        expected: &'static str,
    },
    Range {
        at: Loc,
        field: &'static str,
    },
    UnsupportedKind {
        at: Option<Loc>,
        ty: Option<i32>,
    },
    Slot {
        at: Option<Loc>,
        slot: ScreenKind,
        found: ScreenKind,
    },
    Resolution {
        at: Option<Loc>,
        w: i32,
        h: i32,
    },
    Limit {
        at: Option<Loc>,
        limit: ImportLimit,
    },
    Critical {
        at: Loc,
        part: CriticalPart,
        why: NoteKind,
    },
    IdTaken {
        at: Loc,
        id: String,
        part: CriticalPart,
        by: Object,
    },
    Essential {
        at: Option<Loc>,
        part: EssentialPart,
        why: Option<NoteKind>,
    },
    Expr {
        at: Loc,
        source: CompileError,
    },
    Asset {
        at: Loc,
        source: ImageError,
    },
    Model {
        at: Option<Loc>,
        source: LoadError,
    },
    Lua {
        at: Option<Loc>,
        why: LuaWhy,
    },
}

struct At<'a>(&'a Option<Loc>);

impl fmt::Display for At<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(loc) => write!(f, "{loc}: "),
            None => Ok(()),
        }
    }
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { at, name, .. } => write!(f, "{}cannot read {name}", At(at)),
            Self::Syntax { at, what } => write!(f, "{at}: {what}"),
            Self::Input { at, limit } => write!(f, "{}{limit}", At(at)),
            Self::IncludeCycle { at, chain } => {
                write!(f, "{at}: an include cycle: {}", chain.join(" -> "))
            }
            Self::IncludeWildcard { at } => {
                write!(f, "{at}: an include name with a wildcard")
            }
            Self::Pattern { at } => write!(
                f,
                "{at}: a file choice's path must be a folder and one name with `*` wildcards, \
                 ending in at most one `|tag|`"
            ),
            Self::Type {
                at,
                field,
                expected,
            } => write!(f, "{at}: `{field}` must be {expected}"),
            Self::Range { at, field } => write!(f, "{at}: `{field}` is outside i32"),
            Self::UnsupportedKind { at, ty: None } => {
                write!(f, "{}names no screen type", At(at))
            }
            Self::UnsupportedKind { at, ty: Some(ty) } => {
                write!(f, "{}type {ty} is not a supported screen kind", At(at))
            }
            Self::Slot { at, slot, found } => {
                write!(f, "{}a {found} skin in the {slot} slot", At(at))
            }
            Self::Resolution { at, w, h } => {
                write!(f, "{}an unsupported skin size {w}x{h}", At(at))
            }
            Self::Limit { at, limit } => write!(f, "{}{limit}", At(at)),
            Self::Critical { at, part, why } => {
                write!(f, "{at}: the {part} cannot be imported: {why}")
            }
            Self::IdTaken { at, id, part, by } => {
                write!(f, "{at}: the {part} cannot be imported: its id {id:?} ")?;
                match table_name(*by) {
                    Some(table) => write!(f, "is taken first by the `{table}` table"),
                    None => f.write_str("is a built-in image's"),
                }
            }
            Self::Essential {
                at,
                part,
                why: Some(why),
            } => write!(f, "{}the {part} cannot be imported: {why}", At(at)),
            Self::Essential {
                at,
                part,
                why: None,
            } => write!(f, "{}the skin has no {part}", At(at)),
            Self::Expr { at, .. } => write!(f, "{at}: an imported expression"),
            Self::Asset { at, .. } => write!(f, "{at}: a play-critical image"),
            Self::Model { at, .. } => write!(f, "{}the skin model refused the skin", At(at)),
            Self::Lua { at, why } => write!(f, "{}{why}", At(at)),
        }
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            Self::Expr { source, .. } => Some(source),
            Self::Asset { source, .. } => Some(source),
            Self::Model { source, .. } => Some(source),
            _ => None,
        }
    }
}
