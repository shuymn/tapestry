use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use skin_model::{FileId, Root, RootError, ScreenKind};

use self::digit_offsets::DigitOffsetTables;
use crate::error::{ImportError, InputLimit, Loc};
use crate::import::geom::Q;
use crate::json;
use crate::limits::{
    Limits, MAX_FILE_BYTES, MAX_INCLUDE_DEPTH, MAX_INCLUDE_PARSES, MAX_INPUT_BYTES,
};
use crate::lua::{Cancel, LuaWhy, Store};
use crate::tree::{Arena, ESCAPED, Kind, NONE, Scalar, Text, Unescape};

fn kind_of(ty: i32) -> Option<ScreenKind> {
    match ty {
        0 => Some(ScreenKind::Play),
        5 => Some(ScreenKind::Selection),
        6 => Some(ScreenKind::Decision),
        7 => Some(ScreenKind::Result),
        _ => None,
    }
}

pub struct Definition {
    root: Root,
    pub(crate) arena: Arena,
    entry: FileId,
    entry_nodes: usize,
    entry_bytes: u64,
    entry_parses: u32,
    store: Option<Store>,
    top: u32,
    limits: Limits,
    pub(crate) run: Run,
    cancel: Option<Cancel>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Run {
    input_bytes: u64,
    parses: u32,
    decoded: u64,
    expanded: usize,
    pub(crate) entries: usize,
}

pub struct Resolved<'d> {
    pub(crate) def: &'d mut Definition,
    pub(crate) kind: ScreenKind,
    pub(crate) kind_node: u32,
    pub(crate) name: Option<u32>,
    pub(crate) author: Option<u32>,
    pub(crate) size: [u32; 2],
    pub(crate) options: Vec<u32>,
    pub(crate) files: Vec<u32>,
    pub(crate) offsets: Vec<u32>,
}

fn dir_of(name: &str) -> String {
    name.rsplit_once('/')
        .map_or(String::new(), |(d, _)| d.to_owned())
}

fn read_file(
    root: &Root,
    name: &str,
    used: u64,
    at: impl FnOnce() -> Option<Loc>,
) -> Result<(Vec<u8>, FileId), ImportError> {
    let max = MAX_FILE_BYTES.min(MAX_INPUT_BYTES.saturating_sub(used));
    root.read(name, max).map_err(|source| match source {
        RootError::TooLarge { len, .. } => ImportError::Input {
            at: at(),
            limit: if len > MAX_FILE_BYTES {
                InputLimit::FileBytes
            } else {
                InputLimit::InputBytes
            },
        },
        source => ImportError::Read {
            at: at(),
            name: name.to_owned(),
            source,
        },
    })
}

fn truncated(raw: &str) -> Option<i32> {
    let (negative, rest) = match raw.as_bytes().first() {
        Some(b'-') => (true, raw.get(1..)?),
        Some(b'+') => (false, raw.get(1..)?),
        _ => (false, raw),
    };
    let (mantissa, exp) = match rest.find(['e', 'E']) {
        Some(i) => (rest.get(..i)?, rest.get(i + 1..)?),
        None => (rest, "0"),
    };
    if !integer_shaped(exp) {
        return None;
    }
    let exp = exp.parse::<i64>().unwrap_or(if exp.starts_with('-') {
        i64::MIN
    } else {
        i64::MAX
    });
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let point = i64::try_from(int.len()).ok()?.saturating_add(exp);
    let (mut v, mut read) = (0_i64, 0_i64);
    for b in int.bytes().chain(frac.bytes()) {
        let d = char::from(b).to_digit(10)?;
        if read < point {
            v = v.checked_mul(10)?.checked_add(i64::from(d))?;
            read += 1;
        }
    }
    if v != 0 {
        for _ in read..point {
            v = v.checked_mul(10)?;
        }
    }
    i32::try_from(if negative { -v } else { v }).ok()
}

fn integer_shaped(s: &str) -> bool {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

impl Definition {
    pub fn read(root: &Path, file: &str) -> Result<Self, ImportError> {
        Self::read_with(root, file, Limits::STANDARD)
    }

    pub(crate) fn read_with(root: &Path, file: &str, limits: Limits) -> Result<Self, ImportError> {
        let root = Root::new(root).map_err(|source| ImportError::Read {
            at: None,
            name: root.display().to_string(),
            source,
        })?;
        let (bytes, entry) = read_file(&root, file, 0, || None)?;
        let entry_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let mut arena = Arena::new();
        arena.files.push(Text {
            name: entry.name().to_owned(),
            dir: dir_of(entry.name()),
            bytes: bytes.into_boxed_slice(),
        });
        let top = json::parse(&mut arena, 0, 0)?;
        Ok(Self {
            root,
            entry_nodes: arena.nodes.len(),
            arena,
            entry,
            entry_bytes,
            entry_parses: 0,
            store: None,
            top,
            limits,
            run: Run::default(),
            cancel: None,
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "a candidate's state, each part its own"
    )]
    pub(crate) fn from_lua(
        root: Root,
        entry: FileId,
        arena: Arena,
        top: u32,
        input_bytes: u64,
        loads: u32,
        store: Store,
        cancel: Cancel,
    ) -> Self {
        Self {
            root,
            entry_nodes: arena.nodes.len(),
            arena,
            entry,
            entry_bytes: input_bytes,
            entry_parses: loads,
            store: Some(store),
            top,
            limits: Limits::STANDARD,
            run: Run::default(),
            cancel: Some(cancel),
        }
    }

    pub(crate) fn input_bytes(&self) -> u64 {
        self.run.input_bytes
    }

    pub(crate) fn parses(&self) -> u32 {
        self.run.parses
    }

    pub(crate) fn take_store(&mut self) -> Store {
        self.store.take().unwrap_or_default()
    }

    pub fn observe(&mut self, cancel: Cancel) {
        self.cancel = Some(cancel);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(Cancel::is_cancelled)
    }

    pub(crate) fn cancelled(&self, at: impl FnOnce() -> Option<Loc>) -> Result<(), ImportError> {
        if self.is_cancelled() {
            return Err(Self::cancellation(at()));
        }
        Ok(())
    }

    pub(crate) fn cancellation(at: Option<Loc>) -> ImportError {
        ImportError::Lua {
            at,
            why: LuaWhy::Cancelled,
        }
    }

    pub(crate) fn root(&self) -> &Root {
        &self.root
    }

    pub(crate) fn top(&self) -> u32 {
        self.top
    }

    pub(crate) fn entry_dir(&self) -> &str {
        &self.arena.files[0].dir
    }

    pub(crate) fn loc(&self, id: u32) -> Loc {
        self.arena.loc(id)
    }

    pub(crate) fn type_error(
        &self,
        id: u32,
        field: &'static str,
        expected: &'static str,
    ) -> ImportError {
        ImportError::Type {
            at: self.loc(id),
            field,
            expected,
        }
    }

    fn decode(&mut self, id: u32, escaped: bool) -> Result<String, ImportError> {
        let raw = self.arena.raw(id);
        let len: usize = Unescape::new(raw, escaped).map(char::len_utf8).sum();
        let len64 = u64::try_from(len).unwrap_or(u64::MAX);
        if self.run.decoded.saturating_add(len64) > self.limits.decoded_bytes {
            return Err(ImportError::Input {
                at: Some(self.loc(id)),
                limit: InputLimit::DecodedBytes,
            });
        }
        self.run.decoded += len64;
        let mut s = String::with_capacity(len);
        s.extend(Unescape::new(self.arena.raw(id), escaped));
        Ok(s)
    }

    pub(crate) fn callable_error(&self, id: u32, field: &'static str) -> ImportError {
        ImportError::Lua {
            at: Some(self.loc(id)),
            why: LuaWhy::Callable { field },
        }
    }

    pub(crate) fn mixed_error(&self, id: u32) -> ImportError {
        ImportError::Lua {
            at: Some(self.loc(id)),
            why: LuaWhy::Mixed,
        }
    }

    pub(crate) fn string(
        &mut self,
        id: u32,
        field: &'static str,
    ) -> Result<Option<String>, ImportError> {
        match self.arena.scalar(id) {
            Scalar::Object | Scalar::Array | Scalar::Float(_) => {
                Err(self.type_error(id, field, "a string"))
            }
            Scalar::Null => Ok(None),
            Scalar::Bool(_) | Scalar::Long(_) | Scalar::Double(_) => {
                let escaped = self.arena.node(id).flags & ESCAPED != 0;
                self.decode(id, escaped).map(Some)
            }
            Scalar::Str { escaped, .. } => self.decode(id, escaped).map(Some),
            Scalar::Int(v) => {
                let s = v.to_string();
                let len = u64::try_from(s.len()).unwrap_or(u64::MAX);
                if self.run.decoded.saturating_add(len) > self.limits.decoded_bytes {
                    return Err(ImportError::Input {
                        at: Some(self.loc(id)),
                        limit: InputLimit::DecodedBytes,
                    });
                }
                self.run.decoded += len;
                Ok(Some(s))
            }
            Scalar::Callable => Err(self.callable_error(id, field)),
        }
    }

    pub(crate) fn int(&mut self, id: u32, field: &'static str) -> Result<i32, ImportError> {
        let range = |d: &Self| ImportError::Range {
            at: d.loc(id),
            field,
        };
        match self.arena.scalar(id) {
            Scalar::Long(raw) => raw
                .parse::<i64>()
                .ok()
                .and_then(|v| i32::try_from(v).ok())
                .ok_or_else(|| range(self)),
            Scalar::Double(raw) => truncated(raw).ok_or_else(|| range(self)),
            Scalar::Str { raw, escaped } => {
                let decoded;
                let s = if escaped {
                    decoded = self.decode(id, true)?;
                    decoded.as_str()
                } else {
                    raw
                };
                match s.parse::<i32>() {
                    Ok(v) => Ok(v),
                    Err(_) if integer_shaped(s) => Err(range(self)),
                    Err(_) => Err(self.type_error(id, field, "an integer")),
                }
            }
            Scalar::Int(v) => i32::try_from(v).map_err(|_| range(self)),
            Scalar::Float(v) => Q::float(v.trunc())
                .and_then(Q::integer)
                .and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| range(self)),
            Scalar::Callable => Err(self.callable_error(id, field)),
            Scalar::Null | Scalar::Bool(_) | Scalar::Object | Scalar::Array => {
                Err(self.type_error(id, field, "an integer"))
            }
        }
    }

    pub(crate) fn float(&mut self, id: u32, field: &'static str) -> Result<f32, ImportError> {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a double narrows to the nearest `f32`, as `as` does"
        )]
        let narrow = |v: f64| v as f32;
        #[expect(
            clippy::cast_precision_loss,
            reason = "a long rounds to the nearest `f32`, as `as` does"
        )]
        let long = |v: i64| v as f32;
        match self.arena.scalar(id) {
            Scalar::Long(raw) => raw
                .parse::<i64>()
                .map(long)
                .map_err(|_| self.type_error(id, field, "a number")),
            Scalar::Double(raw) => raw
                .parse::<f64>()
                .map(narrow)
                .map_err(|_| self.type_error(id, field, "a number")),
            Scalar::Int(v) => Ok(long(v)),
            Scalar::Float(v) => Ok(narrow(v)),
            Scalar::Str { raw, escaped } => {
                let lua = self.arena.is_lua_scalar(id);
                let decoded;
                let s = if escaped {
                    decoded = self.decode(id, true)?;
                    decoded.as_str()
                } else {
                    raw
                };
                if lua {
                    return Ok(crate::numeral::number(s.as_bytes()).map_or(0.0, narrow));
                }
                crate::numeral::decimal(s.as_bytes())
                    .map(narrow)
                    .ok_or_else(|| self.type_error(id, field, "a number"))
            }
            Scalar::Callable => Err(self.callable_error(id, field)),
            Scalar::Null | Scalar::Bool(_) | Scalar::Object | Scalar::Array => {
                Err(self.type_error(id, field, "a number"))
            }
        }
    }

    pub(crate) fn exact_int(&mut self, id: u32, field: &'static str) -> Result<i32, ImportError> {
        let raw = match self.arena.scalar(id) {
            Scalar::Double(raw) => raw,
            Scalar::Float(v) if v.is_finite() && v.trunc() != v => {
                return Err(self.type_error(id, field, "an integer"));
            }
            _ => return self.int(id, field),
        };
        let q = Q::decimal(raw).ok_or_else(|| ImportError::Range {
            at: self.loc(id),
            field,
        })?;
        let n = q
            .integer()
            .ok_or_else(|| self.type_error(id, field, "an integer"))?;
        i32::try_from(n).map_err(|_| ImportError::Range {
            at: self.loc(id),
            field,
        })
    }

    pub(crate) fn bool(&self, id: u32, field: &'static str) -> Result<bool, ImportError> {
        match self.arena.scalar(id) {
            Scalar::Bool(b) => Ok(b),
            Scalar::Long(_) | Scalar::Double(_) | Scalar::Int(_) | Scalar::Float(_) => Ok(false),
            Scalar::Callable => Err(self.callable_error(id, field)),
            Scalar::Str { raw, escaped } => Ok(Unescape::new(raw, escaped)
                .map(|c| c.to_ascii_lowercase())
                .eq("true".chars())),
            Scalar::Null | Scalar::Object | Scalar::Array => {
                Err(self.type_error(id, field, "a boolean"))
            }
        }
    }

    pub(crate) fn fields<const N: usize>(&self, id: u32, fields: [&str; N]) -> [Option<u32>; N] {
        if !self.arena.is_object(id) {
            return [None; N];
        }
        fields.map(|f| self.arena.last_member(id, f))
    }

    pub(crate) fn kind(&mut self) -> Result<(ScreenKind, u32), ImportError> {
        let top = self.top;
        if !self.arena.is_object(top) {
            return Err(self.type_error(top, "(root)", "an object"));
        }
        let [ty] = self.fields(top, ["type"]);
        self.kind_at(ty)
    }

    fn kind_at(&mut self, ty: Option<u32>) -> Result<(ScreenKind, u32), ImportError> {
        let Some(id) = ty else {
            return Err(ImportError::UnsupportedKind { at: None, ty: None });
        };
        let n = self.int(id, "type")?;
        match kind_of(n) {
            Some(kind) => Ok((kind, id)),
            None => Err(ImportError::UnsupportedKind {
                at: Some(self.loc(id)),
                ty: Some(n),
            }),
        }
    }
}

pub fn resolve<'d>(
    def: &'d mut Definition,
    enabled: &BTreeSet<i32>,
) -> Result<Resolved<'d>, ImportError> {
    def.arena.nodes.truncate(def.entry_nodes);
    def.arena.files.truncate(1);
    def.run = Run {
        input_bytes: def.entry_bytes,
        parses: def.entry_parses,
        ..Run::default()
    };
    let (kind, kind_node) = def.kind()?;
    let [w, h, name, author, property, filepath, offset] = def.fields(
        def.top,
        ["w", "h", "name", "author", "property", "filepath", "offset"],
    );
    let w_v = w.map_or(Ok(1280), |id| def.int(id, "w"))?;
    let h_v = h.map_or(Ok(720), |id| def.int(id, "h"))?;
    let size = crate::header::SIZES
        .iter()
        .find(|&&[sw, sh]| i64::from(sw) == i64::from(w_v) && i64::from(sh) == i64::from(h_v))
        .copied()
        .ok_or_else(|| ImportError::Resolution {
            at: w.or(h).map(|id| def.loc(id)),
            w: w_v,
            h: h_v,
        })?;
    let mut r = Resolver {
        chain: vec![def.entry.clone()],
        def,
        enabled,
        strict: None,
    };
    let mut lists = [Vec::new(), Vec::new(), Vec::new()];
    for (field, out) in [property, filepath, offset].into_iter().zip(&mut lists) {
        if let Some(id) = field {
            r.array(id, 2, out)?;
        }
    }
    let [options, files, offsets] = lists;
    Ok(Resolved {
        def: r.def,
        kind,
        kind_node,
        name,
        author,
        size,
        options,
        files,
        offsets,
    })
}

pub(crate) const ARRAYS: [&str; 22] = [
    "source",
    "font",
    "image",
    "imageset",
    "value",
    "floatvalue",
    "text",
    "slider",
    "graph",
    "gaugegraph",
    "judgegraph",
    "bpmgraph",
    "hiterrorvisualizer",
    "timingvisualizer",
    "timingdistributiongraph",
    "hiddenCover",
    "liftCover",
    "judge",
    "pmchara",
    "customTimers",
    "customEvents",
    "destination",
];

pub(crate) const RECORDS: [&str; 5] = ["gauge", "practice", "bga", "note", "songlist"];

const SELECTION_ONLY: [&str; 2] = ["customEvents", "songlist"];

pub(crate) const SONG_LIST_FIELDS: [&str; 9] = [
    "listoff",
    "liston",
    "text",
    "level",
    "lamp",
    "playerlamp",
    "rivallamp",
    "trophy",
    "label",
];

#[derive(Debug, Default)]
pub(crate) struct Tables {
    pub(crate) arrays: [Vec<u32>; ARRAYS.len()],
    pub(crate) records: [Option<u32>; RECORDS.len()],
    pub(crate) keys: Vec<u32>,
    pub(crate) key_ends: Vec<u32>,
    pub(crate) nested: HashMap<u32, Vec<u32>>,
    pub(crate) digit_offsets: DigitOffsetTables,
}

impl Resolved<'_> {
    pub(crate) fn tables(&mut self, enabled: &BTreeSet<i32>) -> Result<Tables, ImportError> {
        let top = self.def.top;
        let def = &mut *self.def;
        let mut r = Resolver {
            chain: vec![def.entry.clone()],
            def,
            enabled,
            strict: None,
        };
        let mut t = Tables::default();
        let read =
            |name: &str| self.kind == ScreenKind::Selection || !SELECTION_ONLY.contains(&name);
        for (name, out) in ARRAYS.iter().zip(&mut t.arrays) {
            if !read(name) {
                continue;
            }
            let Some(id) = r.def.arena.last_member(top, name) else {
                continue;
            };
            r.array(id, 2, out)?;
        }
        for (name, out) in RECORDS.iter().zip(&mut t.records) {
            if !read(name) {
                continue;
            }
            if let Some(id) = r.def.arena.last_member(top, name) {
                *out = r.record(id, 2)?;
            }
        }
        if let Some(note) = RECORDS
            .iter()
            .position(|n| *n == "note")
            .and_then(|i| t.records.get(i).copied().flatten())
        {
            let [dst, group, bpm, stop, time] =
                r.def.fields(note, ["dst", "group", "bpm", "stop", "time"]);
            if let Some(dst) = dst {
                r.nested_array(dst, 3, &mut t.nested)?;
            }
            if let Some(group) = group {
                r.groups(group, 3, &mut t.nested)?;
            }
            for list in [bpm, stop, time].into_iter().flatten() {
                r.nested_destinations(list, 3, &mut t.nested)?;
            }
        }
        if let Some(list) = RECORDS
            .iter()
            .position(|n| *n == "songlist")
            .and_then(|i| t.records.get(i).copied().flatten())
        {
            for field in r.def.fields(list, SONG_LIST_FIELDS).into_iter().flatten() {
                r.nested_destinations(field, 3, &mut t.nested)?;
            }
        }
        if let Some(values) = ARRAYS
            .iter()
            .position(|n| *n == "value")
            .and_then(|i| t.arrays.get(i))
        {
            r.digit_offsets(values, 3, &mut t.digit_offsets)?;
        }
        if let Some(i) = ARRAYS.iter().position(|n| *n == "judge") {
            let judges = t.arrays.get(i).cloned().unwrap_or_default();
            for judge in judges {
                let [images, numbers] = r.def.fields(judge, ["images", "numbers"]);
                for list in [images, numbers].into_iter().flatten() {
                    r.nested_destinations(list, 4, &mut t.nested)?;
                }
            }
        }
        let [.., destinations] = &t.arrays;
        let destinations = destinations.clone();
        for d in destinations {
            if let Some(dst) = r.def.fields(d, ["dst"])[0] {
                r.array(dst, 4, &mut t.keys)?;
            }
            t.key_ends
                .push(u32::try_from(t.keys.len()).unwrap_or(u32::MAX));
        }
        Ok(t)
    }
}

struct Resolver<'d, 'e> {
    def: &'d mut Definition,
    enabled: &'e BTreeSet<i32>,
    chain: Vec<FileId>,
    strict: Option<&'static str>,
}

impl Resolver<'_, '_> {
    fn arena(&self) -> &Arena {
        &self.def.arena
    }

    fn nested_array(
        &mut self,
        id: u32,
        depth: u32,
        nested: &mut HashMap<u32, Vec<u32>>,
    ) -> Result<(), ImportError> {
        let mut out = Vec::new();
        self.array(id, depth, &mut out)?;
        out.shrink_to_fit();
        nested.insert(id, out);
        Ok(())
    }

    fn nested_destinations(
        &mut self,
        id: u32,
        depth: u32,
        nested: &mut HashMap<u32, Vec<u32>>,
    ) -> Result<(), ImportError> {
        self.nested_array(id, depth, nested)?;
        let mut i = 0;
        while let Some(&d) = nested.get(&id).and_then(|l| l.get(i)) {
            i += 1;
            if let Some(dst) = self.def.fields(d, ["dst"])[0] {
                self.nested_array(dst, depth + 2, nested)?;
            }
        }
        Ok(())
    }

    fn groups(
        &mut self,
        id: u32,
        depth: u32,
        nested: &mut HashMap<u32, Vec<u32>>,
    ) -> Result<(), ImportError> {
        self.strict_array(id, depth, "group", nested)?;
        let mut i = 0;
        while let Some(&d) = nested.get(&id).and_then(|l| l.get(i)) {
            i += 1;
            if !self.arena().is_object(d) {
                return Err(self.def.type_error(d, "group", "an object"));
            }
            let Some(dst) = self.def.fields(d, ["dst"])[0] else {
                continue;
            };
            self.strict_array(dst, depth + 2, "dst", nested)?;
            let bad = nested
                .get(&dst)
                .and_then(|keys| keys.iter().find(|&&k| !self.arena().is_object(k)))
                .copied();
            if let Some(k) = bad {
                return Err(self.def.type_error(k, "dst", "an object"));
            }
        }
        Ok(())
    }

    fn strict_array(
        &mut self,
        id: u32,
        depth: u32,
        field: &'static str,
        nested: &mut HashMap<u32, Vec<u32>>,
    ) -> Result<(), ImportError> {
        self.strict = Some(field);
        let r = self.nested_array(id, depth, nested);
        self.strict = None;
        r
    }

    fn emit(&mut self, record: u32, out: &mut Vec<u32>) -> Result<(), ImportError> {
        self.count(record)?;
        out.push(record);
        Ok(())
    }

    fn count(&mut self, record: u32) -> Result<(), ImportError> {
        if self.def.run.expanded >= self.def.limits.expanded {
            return Err(ImportError::Input {
                at: Some(self.def.loc(record)),
                limit: InputLimit::Expanded,
            });
        }
        self.def.run.expanded += 1;
        Ok(())
    }

    fn array(&mut self, id: u32, depth: u32, out: &mut Vec<u32>) -> Result<(), ImportError> {
        if let Some(member) = self.arena().first_member_ci(id, "include") {
            return self.include(member, depth, |r, root, d| r.array(root, d, out));
        }
        let kind = self.arena().node(id).kind;
        match kind {
            Kind::Array | Kind::Empty => {
                let mut next = self.arena().node(id).first_child;
                while next != NONE {
                    let item = next;
                    next = self.arena().node(item).next_sibling;
                    self.item(item, depth + 1, out)?;
                }
                Ok(())
            }
            Kind::Object => match self.strict {
                Some(field) => Err(self.def.type_error(id, field, "an array")),
                None => match self.record(id, depth)? {
                    Some(rec) => self.emit(rec, out),
                    None => Ok(()),
                },
            },
            Kind::Mixed => Err(self.def.mixed_error(id)),
            Kind::Quoted | Kind::Bare | Kind::Lua => match self.strict {
                _ if self.callable(id) => Err(self.def.callable_error(id, "other")),
                Some(field) if !matches!(self.arena().scalar(id), Scalar::Null) => {
                    Err(self.def.type_error(id, field, "an array"))
                }
                _ => Ok(()),
            },
        }
    }

    fn item(&mut self, item: u32, depth: u32, out: &mut Vec<u32>) -> Result<(), ImportError> {
        let a = self.arena();
        let cond = a.first_member_ci(item, "if");
        let value = a.first_member_ci(item, "value");
        let values = a.first_member_ci(item, "values");
        if let Some(cond) = cond.filter(|_| value.is_some() || values.is_some()) {
            if self.test(Some(cond))? {
                if let Some(v) = value
                    && let Some(rec) = self.record(v, depth + 1)?
                {
                    self.emit(rec, out)?;
                }
                if let Some(vs) = values {
                    self.array(vs, depth + 1, out)?;
                }
            }
            return Ok(());
        }
        if let Some(member) = self.arena().first_member_ci(item, "include") {
            return self.include(member, depth, |r, root, d| r.array(root, d, out));
        }
        match self.record(item, depth)? {
            Some(rec) => self.emit(rec, out),
            None => Ok(()),
        }
    }

    fn record(&mut self, id: u32, depth: u32) -> Result<Option<u32>, ImportError> {
        if let Some(member) = self.arena().first_member_ci(id, "include") {
            return self.include(member, depth, |r, root, d| r.record(root, d));
        }
        let kind = self.arena().node(id).kind;
        match kind {
            Kind::Array => {
                let mut next = self.arena().node(id).first_child;
                while next != NONE {
                    let branch = next;
                    next = self.arena().node(branch).next_sibling;
                    if self.callable(branch) {
                        return Err(self.def.callable_error(branch, "other"));
                    }
                    if self.arena().is_mixed(branch) {
                        return Err(self.def.mixed_error(branch));
                    }
                    let cond = self.arena().first_member_ci(branch, "if");
                    if self.test(cond)? {
                        return match self.arena().first_member_ci(branch, "value") {
                            Some(v) => self.record(v, depth + 2),
                            None => Ok(None),
                        };
                    }
                }
                Ok(None)
            }
            _ if self.callable(id) => Err(self.def.callable_error(id, "other")),
            _ => Ok(Some(id)),
        }
    }

    fn callable(&self, id: u32) -> bool {
        matches!(self.arena().scalar(id), Scalar::Callable)
    }

    fn is_number(&self, id: u32) -> bool {
        self.arena().scalar(id).is_number()
    }

    fn test(&mut self, cond: Option<u32>) -> Result<bool, ImportError> {
        let Some(cond) = cond else {
            return Ok(true);
        };
        if !self.arena().is_array(cond) {
            return self.test_one(cond);
        }
        let mut next = self.arena().node(cond).first_child;
        while next != NONE {
            let item = next;
            next = self.arena().node(item).next_sibling;
            let held = if self.arena().is_array(item) {
                let mut held = false;
                let mut alt = self.arena().node(item).first_child;
                while alt != NONE {
                    let one = alt;
                    alt = self.arena().node(one).next_sibling;
                    if self.test_one(one)? {
                        held = true;
                        break;
                    }
                }
                held
            } else {
                self.test_one(item)?
            };
            if !held {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn test_one(&mut self, id: u32) -> Result<bool, ImportError> {
        if self.callable(id) {
            return Err(self.def.callable_error(id, "if"));
        }
        if self.arena().is_mixed(id) {
            return Err(self.def.mixed_error(id));
        }
        if !self.is_number(id) {
            return Ok(false);
        }
        let op = self.def.int(id, "if")?;
        if op >= 0 {
            return Ok(self.enabled.contains(&op));
        }
        let neg = op.checked_neg().ok_or_else(|| ImportError::Range {
            at: self.def.loc(id),
            field: "if",
        })?;
        Ok(!self.enabled.contains(&neg))
    }

    fn include<T>(
        &mut self,
        member: u32,
        depth: u32,
        then: impl FnOnce(&mut Self, u32, u32) -> Result<T, ImportError>,
    ) -> Result<T, ImportError> {
        let Some(name) = self.def.string(member, "include")? else {
            return Err(self.def.type_error(member, "include", "a file name"));
        };
        self.def.cancelled(|| Some(self.def.loc(member)))?;
        if self.chain.len() > MAX_INCLUDE_DEPTH as usize {
            return Err(ImportError::Input {
                at: Some(self.def.loc(member)),
                limit: InputLimit::IncludeDepth,
            });
        }
        if self.def.run.parses >= MAX_INCLUDE_PARSES {
            return Err(ImportError::Input {
                at: Some(self.def.loc(member)),
                limit: InputLimit::IncludeParses,
            });
        }
        self.def.run.parses += 1;
        if name.starts_with(['/', '\\']) {
            return Err(ImportError::Read {
                at: Some(self.def.loc(member)),
                name,
                source: RootError::Rejected,
            });
        }
        if name.contains('*') {
            return Err(ImportError::IncludeWildcard {
                at: self.def.loc(member),
            });
        }
        let file = self.arena().node(member).file;
        let dir = &self.arena().files[usize::from(file)].dir;
        let joined = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        let (bytes, id) = match self.def.store.as_mut() {
            Some(store) => {
                let mut used = self.def.run.input_bytes;
                let at = || Some(self.def.arena.loc(member));
                let read = store.source(&self.def.root, &joined, &mut used, at);
                self.def.run.input_bytes = used;
                let (id, bytes) = read?;
                (bytes.to_vec(), id)
            }
            None => read_file(&self.def.root, &joined, self.def.run.input_bytes, || {
                Some(self.def.loc(member))
            })?,
        };
        if self.chain.contains(&id) {
            let mut chain: Vec<String> = self.chain.iter().map(|f| f.name().to_owned()).collect();
            chain.push(id.name().to_owned());
            return Err(ImportError::IncludeCycle {
                at: self.def.loc(member),
                chain,
            });
        }
        if self.def.store.is_none() {
            self.def.run.input_bytes += u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        }
        let index = u16::try_from(self.arena().files.len()).map_err(|_| ImportError::Input {
            at: Some(self.def.loc(member)),
            limit: InputLimit::IncludeParses,
        })?;
        self.def.arena.files.push(Text {
            name: id.name().to_owned(),
            dir: dir_of(id.name()),
            bytes: bytes.into_boxed_slice(),
        });
        let root = json::parse(&mut self.def.arena, index, depth)?;
        self.def.cancelled(|| Some(self.def.loc(member)))?;
        self.chain.push(id);
        let result = then(self, root, depth + 1);
        self.chain.pop();
        result
    }
}

pub(crate) mod digit_offsets;
#[cfg(test)]
mod tests;
