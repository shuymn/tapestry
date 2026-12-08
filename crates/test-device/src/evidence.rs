use std::fmt;

use serde::Deserialize;
use serde::de::DeserializeOwned;

pub trait Kinds: DeserializeOwned {
    const FIRST: Option<&'static str>;
    const END: Option<&'static str>;

    fn kind(&self) -> &'static str;

    fn q(&self) -> Option<i64> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stream<R> {
    pub records: Vec<R>,
    pub ended: bool,
    pub dropped: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Utf8 { line: usize },
    Framing { line: usize },
    Record { line: usize, error: String },
    First { want: &'static str },
    SecondFirst { line: usize },
    SecondEnd { line: usize },
    AfterEnd { line: usize },
    Unfinished { ended: bool, dropped: bool },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Utf8 { line } => write!(f, "line {line} is not UTF-8"),
            Self::Framing { line } => {
                write!(f, "line {line} is empty or holds a carriage return")
            }
            Self::Record { line, error } => write!(f, "line {line}: {error}"),
            Self::First { want } => write!(f, "the first record is not `{want}`"),
            Self::SecondFirst { line } => write!(f, "line {line} repeats the first record"),
            Self::SecondEnd { line } => write!(f, "line {line} repeats the end record"),
            Self::AfterEnd { line } => write!(f, "line {line} follows the end record"),
            Self::Unfinished { ended, dropped } => {
                let what = match (ended, dropped) {
                    (false, true) => "has no end record and an unterminated last line",
                    (false, false) => "has no end record",
                    _ => "has an unterminated last line",
                };
                write!(f, "the stream {what}, and its writer was not cut short")
            }
        }
    }
}

pub fn read<R: Kinds>(bytes: &[u8]) -> Result<Stream<R>, Error> {
    let (whole, dropped) = match bytes.iter().rposition(|&b| b == b'\n') {
        Some(i) if i + 1 == bytes.len() => (bytes, None),
        Some(i) => (&bytes[..=i], Some(&bytes[i + 1..])),
        None if bytes.is_empty() => (bytes, None),
        None => (&bytes[..0], Some(bytes)),
    };
    let mut records: Vec<R> = Vec::new();
    let mut ended = false;
    for (i, raw) in whole.split_inclusive(|&b| b == b'\n').enumerate() {
        let line = i + 1;
        let raw = &raw[..raw.len() - 1];
        if raw.is_empty() || raw.contains(&b'\r') {
            return Err(Error::Framing { line });
        }
        let text = std::str::from_utf8(raw).map_err(|_| Error::Utf8 { line })?;
        // serde would also take a struct's fields from a positional array.
        if !text.trim_start_matches([' ', '\t']).starts_with('{') {
            return Err(Error::Record {
                line,
                error: "the line is not a JSON object".into(),
            });
        }
        let record: R = serde_json::from_str(text).map_err(|e| Error::Record {
            line,
            error: e.to_string(),
        })?;
        let kind = record.kind();
        if ended {
            return Err(if Some(kind) == R::END {
                Error::SecondEnd { line }
            } else {
                Error::AfterEnd { line }
            });
        }
        if let Some(first) = R::FIRST {
            if records.is_empty() && kind != first {
                return Err(Error::First { want: first });
            }
            if !records.is_empty() && kind == first {
                return Err(Error::SecondFirst { line });
            }
        }
        ended = Some(kind) == R::END;
        records.push(record);
    }
    if let (Some(first), true) = (R::FIRST, records.is_empty()) {
        return Err(Error::First { want: first });
    }
    Ok(Stream {
        records,
        ended,
        dropped: dropped.map(|d| String::from_utf8_lossy(d).into_owned()),
    })
}

impl<R: Kinds> Stream<R> {
    pub const fn finished(&self, cut: bool) -> Result<(), Error> {
        let ended = self.ended || R::END.is_none();
        let dropped = self.dropped.is_some();
        if (ended && !dropped) || (cut && !self.ended) {
            Ok(())
        } else {
            Err(Error::Unfinished { ended, dropped })
        }
    }

    pub fn of<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a R> + 'a {
        self.records.iter().filter(move |r| r.kind() == kind)
    }
}

// Process ids are reused; the creation time tells processes apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Process {
    pub pid: u32,
    pub created: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reserved {
    pub role: String,
    pub row: String,
    pub run: String,
    pub dir: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Run {
    Start(Start),
    Seal(Seal),
    Spawn(Child),
    Kill(RunKill),
    Sink(RunWindow),
    Held(RunQ),
    Released(RunReleased),
    Stop(RunNote),
    Recovery(RunNote),
    Call(RunCall),
    Quiet(RunLine),
    Close(RunWindow),
    Window(RunWindow),
    Player(RunPlayer),
    Mode(RunLine),
    Shot(RunShot),
    Attach(RunAttach),
    Capture(RunCapture),
    Barrier(RunQ),
    Exit(Exit),
    End(RunEnd),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub run: String,
    pub row: String,
    pub role: String,
    pub build: String,
    pub process: Process,
    pub commit: String,
    pub tag: u16,
    pub cut: i32,
    pub args: Vec<String>,
    pub set: Option<String>,
    pub inner: Option<Reserved>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seal {
    pub run: String,
    pub role: String,
    pub path: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Child {
    pub q: i64,
    pub name: String,
    pub process: Process,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunKill {
    pub q: i64,
    pub name: String,
    pub process: Process,
    pub requested: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunWindow {
    pub q: i64,
    pub window: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunQ {
    pub q: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunCall {
    pub q: i64,
    pub tag: u32,
    pub what: String,
    pub point: [i32; 2],
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunShot {
    pub q: i64,
    pub what: String,
    pub process: Process,
    pub client: u32,
    pub size: [i32; 2],
    pub requested: i64,
    pub frame: RunFrame,
    pub volumes: Vec<(u8, u32, i64, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunAttach {
    pub q: i64,
    pub process: Process,
    pub window: u64,
    pub client: [i32; 4],
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunCapture {
    pub q: i64,
    pub what: String,
    pub process: Process,
    pub window: u64,
    pub client: [i32; 4],
    pub grabs: Vec<RunGrab>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunGrab {
    pub file: String,
    pub before: i64,
    pub after: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunFrame {
    pub previous: u32,
    pub present: u32,
    pub acquired: i64,
    pub presented: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunReleased {
    pub q: i64,
    pub report: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunLine {
    pub q: i64,
    pub line: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunNote {
    pub q: i64,
    pub what: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopiedFile {
    pub name: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunPlayer {
    pub q: i64,
    pub path: String,
    pub source: String,
    pub files: Vec<CopiedFile>,
    pub sha256: String,
    pub expected: String,
    pub declared: Option<String>,
    pub runner_sha256: String,
    pub commit: String,
    pub modified: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exit {
    pub q: i64,
    pub name: String,
    pub process: Process,
    pub code: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunEnd {
    pub exit: i32,
    pub errors: Vec<String>,
}

impl Kinds for Run {
    const FIRST: Option<&'static str> = Some("start");
    const END: Option<&'static str> = Some("end");

    fn kind(&self) -> &'static str {
        match self {
            Self::Start(_) => "start",
            Self::Seal(_) => "seal",
            Self::Spawn(_) => "spawn",
            Self::Sink(_) => "sink",
            Self::Held(_) => "held",
            Self::Released(_) => "released",
            Self::Stop(_) => "stop",
            Self::Recovery(_) => "recovery",
            Self::Call(_) => "call",
            Self::Quiet(_) => "quiet",
            Self::Close(_) => "close",
            Self::Window(_) => "window",
            Self::Player(_) => "player",
            Self::Mode(_) => "mode",
            Self::Shot(_) => "shot",
            Self::Attach(_) => "attach",
            Self::Capture(_) => "capture",
            Self::Barrier(_) => "barrier",
            Self::Kill(_) => "kill",
            Self::Exit(_) => "exit",
            Self::End(_) => "end",
        }
    }

    fn q(&self) -> Option<i64> {
        match self {
            Self::Spawn(c) => Some(c.q),
            Self::Kill(k) => Some(k.q),
            Self::Sink(r) | Self::Close(r) | Self::Window(r) => Some(r.q),
            Self::Call(r) => Some(r.q),
            Self::Quiet(r) | Self::Mode(r) => Some(r.q),
            Self::Held(r) | Self::Barrier(r) => Some(r.q),
            Self::Stop(r) | Self::Recovery(r) => Some(r.q),
            Self::Shot(r) => Some(r.q),
            Self::Attach(r) => Some(r.q),
            Self::Capture(r) => Some(r.q),
            Self::Released(r) => Some(r.q),
            Self::Player(p) => Some(p.q),
            Self::Exit(e) => Some(e.q),
            Self::Start(_) | Self::Seal(_) | Self::End(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Link {
    Open(LinkOpen),
    Cmd(LinkCmd),
    Check(LinkLine),
    Dropped(LinkLine),
    Fence(LinkQ),
    Ans(LinkAnswer),
    Ping(LinkPing),
    Rec(LinkLine),
    Malformed(LinkMalformed),
    Lost(LinkError),
    Refused(LinkError),
    End(LinkEnd),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkOpen {
    pub q: i64,
    pub run: String,
    pub process: Process,
    pub freq: i64,
    pub location: String,
    pub com: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkLine {
    pub q: i64,
    pub line: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkCmd {
    pub q: i64,
    pub line: String,
    pub queued: Option<i64>,
    pub done: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkQ {
    pub q: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkAnswer {
    pub q: i64,
    pub line: String,
    pub sent: Option<i64>,
    pub cmd: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkPing {
    pub n: u32,
    pub sent: i64,
    pub device: u64,
    pub recv: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkMalformed {
    pub q: i64,
    pub case: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkError {
    pub q: i64,
    pub error: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkEnd {
    pub q: i64,
    pub problems: Vec<String>,
}

impl Kinds for Link {
    const FIRST: Option<&'static str> = Some("open");
    const END: Option<&'static str> = Some("end");

    fn kind(&self) -> &'static str {
        match self {
            Self::Open(_) => "open",
            Self::Cmd(_) => "cmd",
            Self::Check(_) => "check",
            Self::Dropped(_) => "dropped",
            Self::Fence(_) => "fence",
            Self::Ans(_) => "ans",
            Self::Ping(_) => "ping",
            Self::Rec(_) => "rec",
            Self::Malformed(_) => "malformed",
            Self::Lost(_) => "lost",
            Self::Refused(_) => "refused",
            Self::End(_) => "end",
        }
    }

    fn q(&self) -> Option<i64> {
        Some(match self {
            Self::Open(r) => r.q,
            Self::Cmd(r) => r.q,
            Self::Rec(r) | Self::Check(r) | Self::Dropped(r) => r.q,
            Self::Fence(r) => r.q,
            Self::Ans(r) => r.q,
            Self::Ping(r) => r.recv,
            Self::Malformed(r) => r.q,
            Self::Lost(r) | Self::Refused(r) => r.q,
            Self::End(r) => r.q,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Recorder {
    Ready(RecorderReady),
    Pad(RecorderPad),
    Key(RecorderKey),
    Mouse(RecorderMouse),
    Dev(RecorderDev),
    Error(RecorderError),
    Beat(RecorderBeat),
    End(RecorderEnd),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecorderBeat {
    pub q: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecorderReady {
    pub q: i64,
    pub run: String,
    pub process: Process,
    pub window: u64,
    pub location: String,
    pub keyboard: Option<u64>,
    pub pad: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Foreground {
    pub window: u64,
    pub pid: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecorderPad {
    pub q: i64,
    pub h: u64,
    pub ours: bool,
    pub bytes: String,
    pub fg: Foreground,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecorderKey {
    pub q: i64,
    pub h: u64,
    pub ours: bool,
    pub code: u16,
    pub down: bool,
    pub fg: Foreground,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecorderMouse {
    pub q: i64,
    pub h: u64,
    pub buttons: u16,
    pub extra: u32,
    pub fg: Foreground,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecorderDev {
    pub q: i64,
    pub h: u64,
    pub change: Change,
    pub ours: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Present,
    Arrival,
    Removal,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecorderError {
    pub from: i64,
    pub to: i64,
    pub what: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecorderEnd {
    pub q: i64,
}

impl Kinds for Recorder {
    const FIRST: Option<&'static str> = Some("ready");
    const END: Option<&'static str> = Some("end");

    fn kind(&self) -> &'static str {
        match self {
            Self::Ready(_) => "ready",
            Self::Pad(_) => "pad",
            Self::Key(_) => "key",
            Self::Mouse(_) => "mouse",
            Self::Dev(_) => "dev",
            Self::Error(_) => "error",
            Self::Beat(_) => "beat",
            Self::End(_) => "end",
        }
    }

    fn q(&self) -> Option<i64> {
        Some(match self {
            Self::Ready(r) => r.q,
            Self::Pad(r) => r.q,
            Self::Key(r) => r.q,
            Self::Mouse(r) => r.q,
            Self::Dev(r) => r.q,
            Self::Error(r) => r.to,
            Self::Beat(r) => r.q,
            Self::End(r) => r.q,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum Reservation {
    Reserved(Set),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Set {
    pub set: String,
    pub row: String,
    pub build: String,
    pub roles: Vec<Reserved>,
}

impl Kinds for Reservation {
    const FIRST: Option<&'static str> = Some("reserved");
    const END: Option<&'static str> = Some("reserved");

    fn kind(&self) -> &'static str {
        "reserved"
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verdict {
    pub row: String,
    pub run: String,
    pub check: String,
    pub outcome: Outcome,
    pub detail: String,
    pub inputs: Vec<Input>,
    pub producer: Producer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Pass,
    Fail,
    Incomplete,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub role: String,
    pub path: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Producer {
    pub name: String,
    pub version: String,
}

impl Kinds for Verdict {
    const FIRST: Option<&'static str> = None;
    const END: Option<&'static str> = None;

    fn kind(&self) -> &'static str {
        "verdict"
    }
}

#[cfg(test)]
mod tests;
