use std::str::Chars;

use crate::error::{ImportError, InputLimit, Loc, Syntax};

pub(crate) const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    Object,
    Array,
    Quoted,
    Bare,
    Lua,
    Empty,
    Mixed,
}

pub(crate) const KEYED: u8 = 1;
pub(crate) const KEY_ESCAPED: u8 = 2;
pub(crate) const ESCAPED: u8 = 4;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Node {
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) key_start: u32,
    pub(crate) key_end: u32,
    pub(crate) first_child: u32,
    pub(crate) next_sibling: u32,
    pub(crate) file: u16,
    pub(crate) kind: Kind,
    pub(crate) flags: u8,
}

pub(crate) struct Text {
    pub(crate) name: String,
    pub(crate) dir: String,
    pub(crate) bytes: Box<[u8]>,
}

pub(crate) struct Arena {
    pub(crate) nodes: Vec<Node>,
    pub(crate) files: Vec<Text>,
    pub(crate) lua: Option<Box<LuaText>>,
}

#[derive(Debug, Default)]
pub(crate) struct LuaText {
    pub(crate) values: Vec<LuaScalar>,
    pub(crate) modules: Vec<String>,
    pub(crate) callables: Vec<Callable>,
    pub(crate) callback_nodes: Vec<u32>,
    pub(crate) analysis: Option<Box<crate::lua::callback::Analysis>>,
    pub(crate) kept: Option<crate::lua::runtime::Kept>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LuaScalar {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str { start: u32, end: u32 },
    Callable(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Callable {
    pub(crate) module: Option<u16>,
    pub(crate) line: u32,
    pub(crate) kind: CallableKind,
    pub(crate) instance: u32,
    pub(crate) root: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallableKind {
    Lua,
    Host(u16),
    Library,
    Observer { api: u16, observer: u32 },
}

/// A value as a field reads it, following the pinned reader's typing:
/// only unquoted tokens are numbers, booleans or null
/// (JsonReader.rl:117-176).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Scalar<'a> {
    Object,
    Array,
    Null,
    Bool(bool),
    Long(&'a str),
    Double(&'a str),
    Str { raw: &'a str, escaped: bool },
    Int(i64),
    Float(f64),
    Callable,
}

impl Scalar<'_> {
    pub(crate) fn is_number(self) -> bool {
        matches!(
            self,
            Self::Long(_) | Self::Double(_) | Self::Int(_) | Self::Float(_)
        )
    }
}

fn text(bytes: &[u8], start: u32, end: u32) -> &str {
    let slice = bytes.get(start as usize..end as usize).unwrap_or_default();
    std::str::from_utf8(slice).unwrap_or_default()
}

pub(crate) struct Unescape<'a> {
    chars: Chars<'a>,
    escaped: bool,
}

impl<'a> Unescape<'a> {
    pub(crate) fn new(raw: &'a str, escaped: bool) -> Self {
        Self {
            chars: raw.chars(),
            escaped,
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let mut v = 0;
        for _ in 0..4 {
            v = v * 16 + self.chars.next()?.to_digit(16)?;
        }
        Some(v)
    }
}

impl Iterator for Unescape<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        let c = self.chars.next()?;
        if !self.escaped || c != '\\' {
            return Some(c);
        }
        // The escapes of JsonReader.rl:398-438.
        Some(match self.chars.next()? {
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let hi = self.hex4().unwrap_or(0xFFFD);
                if (0xD800..0xDC00).contains(&hi) {
                    self.chars.next();
                    self.chars.next();
                    let lo = self.hex4().unwrap_or(0xDC00);
                    char::from_u32(0x10000 + ((hi - 0xD800) << 10) + (lo.wrapping_sub(0xDC00)))
                        .unwrap_or('\u{FFFD}')
                } else {
                    char::from_u32(hi).unwrap_or('\u{FFFD}')
                }
            }
            other => other,
        })
    }
}

pub(crate) fn check_escapes(raw: &[u8]) -> Result<(), (usize, Syntax)> {
    let hex4 = |at: usize| -> Option<u32> {
        let digits = raw.get(at..at + 4)?;
        let s = std::str::from_utf8(digits).ok()?;
        if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(s, 16).ok()
    };
    let mut i = 0;
    while let Some(&b) = raw.get(i) {
        if b != b'\\' {
            i += 1;
            continue;
        }
        match raw.get(i + 1) {
            Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => i += 2,
            Some(b'u') => {
                let unit = hex4(i + 2).ok_or((i, Syntax::InvalidEscape))?;
                if (0xDC00..0xE000).contains(&unit) {
                    return Err((i, Syntax::LoneSurrogate));
                }
                if (0xD800..0xDC00).contains(&unit) {
                    let low = (raw.get(i + 6..i + 8) == Some(b"\\u"))
                        .then(|| hex4(i + 8))
                        .flatten();
                    if !low.is_some_and(|l| (0xDC00..0xE000).contains(&l)) {
                        return Err((i, Syntax::LoneSurrogate));
                    }
                    i += 12;
                } else {
                    i += 6;
                }
            }
            _ => return Err((i, Syntax::InvalidEscape)),
        }
    }
    Ok(())
}

impl Arena {
    pub(crate) fn new() -> Self {
        Self {
            nodes: Vec::new(),
            files: Vec::new(),
            lua: None,
        }
    }

    fn lua_of(&self, file: u16) -> Option<&LuaText> {
        self.lua.as_deref().filter(|_| file == 0)
    }

    fn lua_scalar(&self, n: &Node) -> Option<LuaScalar> {
        if n.kind != Kind::Lua {
            return None;
        }
        self.lua_of(n.file)?.values.get(n.end as usize).copied()
    }

    pub(crate) fn lua_loc(&self, file: u16, offset: u32) -> Option<(u16, u32, u32)> {
        let lua = self.lua_of(file)?;
        let n = self.nodes.get(offset as usize)?;
        if let Some(LuaScalar::Callable(i)) = self.lua_scalar(n)
            && let Some(c) = lua.callables.get(i as usize)
            && let Some(module) = c.module
        {
            return Some((module, c.line, 0));
        }
        Some((0, 0, offset.saturating_add(1)))
    }

    pub(crate) fn sources(&self) -> Vec<String> {
        match &self.lua {
            Some(lua) => lua
                .modules
                .iter()
                .cloned()
                .chain(self.files.iter().skip(1).map(|f| f.name.clone()))
                .collect(),
            None => self.files.iter().map(|f| f.name.clone()).collect(),
        }
    }

    pub(crate) fn source_of(&self, file: u16) -> u16 {
        match &self.lua {
            Some(lua) if file > 0 => {
                let shift = u16::try_from(lua.modules.len()).unwrap_or(u16::MAX);
                file.saturating_add(shift).saturating_sub(1)
            }
            _ => file,
        }
    }

    pub(crate) fn node(&self, id: u32) -> &Node {
        &self.nodes[id as usize]
    }

    fn bytes(&self, node: &Node) -> &[u8] {
        &self.files[usize::from(node.file)].bytes
    }

    pub(crate) fn raw(&self, id: u32) -> &str {
        let n = self.node(id);
        match self.lua_scalar(n) {
            Some(LuaScalar::Str { start, end }) => text(self.bytes(n), start, end),
            Some(LuaScalar::Bool(true)) => "true",
            Some(LuaScalar::Bool(false)) => "false",
            Some(_) => "",
            None => text(self.bytes(n), n.start, n.end),
        }
    }

    pub(crate) fn key(&self, id: u32) -> Option<Unescape<'_>> {
        let n = self.node(id);
        (n.flags & KEYED != 0).then(|| {
            Unescape::new(
                text(self.bytes(n), n.key_start, n.key_end),
                n.flags & KEY_ESCAPED != 0,
            )
        })
    }

    pub(crate) fn is_lua_scalar(&self, id: u32) -> bool {
        matches!(self.node(id).kind, Kind::Lua)
    }

    pub(crate) fn is_array(&self, id: u32) -> bool {
        matches!(self.node(id).kind, Kind::Array | Kind::Empty)
    }

    pub(crate) fn is_object(&self, id: u32) -> bool {
        matches!(self.node(id).kind, Kind::Object | Kind::Empty | Kind::Mixed)
    }

    pub(crate) fn is_mixed(&self, id: u32) -> bool {
        self.node(id).kind == Kind::Mixed
    }

    pub(crate) fn children(&self, id: u32) -> Children<'_> {
        Children {
            arena: self,
            next: self.node(id).first_child,
        }
    }

    /// The last member of object `id` named exactly `name`: an ordinary
    /// field, assigned in order so the last one wins (Json.java:799-803).
    pub(crate) fn last_member(&self, id: u32, name: &str) -> Option<u32> {
        self.children(id)
            .filter(|&c| self.key(c).is_some_and(|k| k.eq(name.chars())))
            .last()
    }

    /// A mixed Lua table has no wrapper member: the source's Lua loader reads no wrapper
    /// (`LuaSkinLoader.java:171-210` at `0.8.9`), and its string keys stay a
    /// record's fields.
    // Source: SF-002
    pub(crate) fn first_member_ci(&self, id: u32, name: &str) -> Option<u32> {
        if !self.is_object(id) || self.is_mixed(id) {
            return None;
        }
        self.children(id).find(|&c| {
            self.key(c).is_some_and(|k| {
                k.map(|c| c.to_ascii_lowercase())
                    .eq(name.chars().map(|c| c.to_ascii_lowercase()))
            })
        })
    }

    pub(crate) fn scalar(&self, id: u32) -> Scalar<'_> {
        let n = *self.node(id);
        let escaped = n.flags & ESCAPED != 0;
        match n.kind {
            Kind::Object | Kind::Empty | Kind::Mixed => Scalar::Object,
            Kind::Array => Scalar::Array,
            Kind::Quoted => Scalar::Str {
                raw: self.raw(id),
                escaped,
            },
            Kind::Lua => match self.lua_scalar(&n) {
                Some(LuaScalar::Int(v)) => Scalar::Int(v),
                Some(LuaScalar::Float(v)) => Scalar::Float(v),
                Some(LuaScalar::Bool(b)) => Scalar::Bool(b),
                Some(LuaScalar::Str { .. }) => Scalar::Str {
                    raw: self.raw(id),
                    escaped: false,
                },
                Some(LuaScalar::Callable(_)) => Scalar::Callable,
                None => Scalar::Null,
            },
            Kind::Bare => {
                let raw = self.raw(id);
                // `true`, `false` and `null` are compared after unescaping
                // (JsonReader.rl:118-128); the number check runs on the
                // token as written (JsonReader.rl:130-176).
                // Source: SF-003
                let is = |word: &str| Unescape::new(raw, escaped).eq(word.chars());
                if is("true") {
                    return Scalar::Bool(true);
                }
                if is("false") {
                    return Scalar::Bool(false);
                }
                if is("null") {
                    return Scalar::Null;
                }
                let long = raw
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b == b'+' || b == b'-');
                let double = !long
                    && raw
                        .bytes()
                        .all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b));
                if long && raw.parse::<i64>().is_ok() {
                    Scalar::Long(raw)
                } else if double && raw.parse::<f64>().is_ok() {
                    Scalar::Double(raw)
                } else {
                    Scalar::Str { raw, escaped }
                }
            }
        }
    }

    pub(crate) fn loc(&self, id: u32) -> Loc {
        let n = self.node(id);
        self.loc_at(n.file, n.start)
    }

    pub(crate) fn loc_at(&self, file: u16, offset: u32) -> Loc {
        #[cfg(test)]
        RESCANS.with(|n| n.set(n.get() + 1));
        if let Some((module, line, col)) = self.lua_loc(file, offset) {
            let modules = self.lua.as_deref().map_or(&[][..], |l| &l.modules[..]);
            return Loc {
                file: modules
                    .get(usize::from(module))
                    .cloned()
                    .unwrap_or_default(),
                line,
                col,
            };
        }
        let t = &self.files[usize::from(file)];
        let before = t.bytes.get(..offset as usize).unwrap_or(&t.bytes);
        let line_start = before
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        let mut col = before[line_start..]
            .iter()
            .filter(|&&b| b & 0xC0 != 0x80)
            .count();
        if line_start == 0 && before.starts_with(BOM) {
            col -= 1;
        }
        let line = before.iter().filter(|&&b| b == b'\n').count();
        Loc {
            file: t.name.clone(),
            line: u32::try_from(line + 1).unwrap_or(u32::MAX),
            col: u32::try_from(col + 1).unwrap_or(u32::MAX),
        }
    }

    pub(crate) fn syntax(&self, file: u16, offset: usize, what: Syntax) -> ImportError {
        ImportError::Syntax {
            at: self.loc_at(file, u32::try_from(offset).unwrap_or(u32::MAX)),
            what,
        }
    }

    pub(crate) fn input(&self, file: u16, offset: usize, limit: InputLimit) -> ImportError {
        ImportError::Input {
            at: Some(self.loc_at(file, u32::try_from(offset).unwrap_or(u32::MAX))),
            limit,
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static RESCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) const BOM: &[u8] = b"\xEF\xBB\xBF";

pub(crate) struct Children<'a> {
    arena: &'a Arena,
    next: u32,
}

impl Iterator for Children<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        if self.next == NONE {
            return None;
        }
        let id = self.next;
        self.next = self.arena.node(id).next_sibling;
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::{Node, check_escapes};
    use crate::error::Syntax;

    #[test]
    fn a_node_is_28_bytes() {
        assert_eq!(size_of::<Node>(), 28);
    }

    #[test]
    fn escapes_are_checked() {
        for good in [
            r#"a\"b\\c\/d\b\f\n\r\t"#,
            r"\u0041",
            r"\u00e9",
            r"\uD83D\uDE00",
        ] {
            assert_eq!(check_escapes(good.as_bytes()), Ok(()), "{good}");
        }
        for (bad, at, what) in [
            (r"ab\x", 2, Syntax::InvalidEscape),
            (r"\u12", 0, Syntax::InvalidEscape),
            (r"\u12G4", 0, Syntax::InvalidEscape),
            (r"\u+123", 0, Syntax::InvalidEscape),
            (r"a\", 1, Syntax::InvalidEscape),
            (r"\uDE00", 0, Syntax::LoneSurrogate),
            (r"\uD83Dx", 0, Syntax::LoneSurrogate),
            (r"\uD83D\u0041", 0, Syntax::LoneSurrogate),
        ] {
            assert_eq!(check_escapes(bad.as_bytes()), Err((at, what)), "{bad}");
        }
    }
}
