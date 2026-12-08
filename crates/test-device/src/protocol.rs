use core::fmt;

use crate::boot::Cause;
use crate::faults::Fault;
use crate::lease::{Reason, Refusal};
use crate::mode::{Mode, Rate, Reporting};
use crate::trace::Ep;

pub const VERSION: u32 = 2;
pub const MAX_CHANGES: usize = 8;
pub const MAX_LINE: usize = 160;
pub const MAX_ANSWER: usize = 255;
pub const BUTTONS: u8 = 16;

struct Same<'a> {
    rest: &'a [u8],
}

impl fmt::Write for Same<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        match self.rest.strip_prefix(s.as_bytes()) {
            Some(rest) => {
                self.rest = rest;
                Ok(())
            }
            None => Err(fmt::Error),
        }
    }
}

pub(crate) fn writes_back(v: &impl fmt::Display, line: &str) -> bool {
    let mut same = Same {
        rest: line.as_bytes(),
    };
    fmt::write(&mut same, format_args!("{v}")).is_ok() && same.rest.is_empty()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Token {
    pub boot: u64,
    pub count: u32,
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}{:08x}", self.boot, self.count)
    }
}

impl Token {
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        if s.len() != 24 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        Some(Self {
            boot: u64::from_str_radix(s.get(..16)?, 16).ok()?,
            count: u32::from_str_radix(s.get(16..)?, 16).ok()?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LeaseId {
    pub token: Token,
    pub n: u32,
}

impl fmt::Display for LeaseId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.token, self.n)
    }
}

impl LeaseId {
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let (token, n) = s.split_once(':')?;
        Some(Self {
            token: Token::parse(token)?,
            n: n.parse().ok()?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Control {
    Key(u8),
    Button(u8),
    Axis,
}

impl Control {
    #[must_use]
    pub const fn ep(self) -> Ep {
        match self {
            Self::Key(_) => Ep::Keyboard,
            Self::Button(_) | Self::Axis => Ep::Pad,
        }
    }

    const fn valid(self) -> bool {
        match self {
            Self::Key(u) => u < 0x80 || (u >= 0xE0 && u <= 0xE7),
            Self::Button(n) => n >= 1 && n <= BUTTONS,
            Self::Axis => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub control: Control,
    pub value: u8,
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.value == 0 { '-' } else { '+' };
        match self.control {
            Control::Key(u) => write!(f, "k{u}{sign}"),
            Control::Button(n) => write!(f, "b{n}{sign}"),
            Control::Axis => write!(f, "x{}", self.value),
        }
    }
}

impl Change {
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let (kind, rest) = s.split_at_checked(1)?;
        let change = if kind == "x" {
            Self {
                control: Control::Axis,
                value: rest.parse().ok()?,
            }
        } else {
            let (n, sign) = rest.split_at_checked(rest.len().checked_sub(1)?)?;
            let value = match sign {
                "+" => 1,
                "-" => 0,
                _ => return None,
            };
            let n = n.parse().ok()?;
            let control = match kind {
                "k" => Control::Key(n),
                "b" => Control::Button(n),
                _ => return None,
            };
            Self { control, value }
        };
        change.control.valid().then_some(change)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub at: u64,
    changes: [Change; MAX_CHANGES],
    len: u8,
}

impl Item {
    #[must_use]
    pub fn new(at: u64, changes: &[Change]) -> Option<Self> {
        let first = changes.first()?;
        if changes.len() > MAX_CHANGES {
            return None;
        }
        let mut out = [*first; MAX_CHANGES];
        for (i, c) in changes.iter().enumerate() {
            if c.control.ep() != first.control.ep()
                || changes.get(..i)?.iter().any(|d| d.control == c.control)
            {
                return None;
            }
            *out.get_mut(i)? = *c;
        }
        Some(Self {
            at,
            changes: out,
            len: u8::try_from(changes.len()).ok()?,
        })
    }

    #[must_use]
    pub fn changes(&self) -> &[Change] {
        self.changes.get(..usize::from(self.len)).unwrap_or(&[])
    }

    #[must_use]
    pub const fn ep(&self) -> Ep {
        self.changes[0].control.ep()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Hello,
    Mode(Mode),
    Lease {
        token: Token,
        ms: u32,
        deadline: u64,
    },
    Renew {
        id: LeaseId,
        deadline: u64,
    },
    Set {
        id: LeaseId,
        change: Change,
    },
    Load,
    Item(Item),
    Arm {
        id: LeaseId,
        at: u64,
    },
    Ping(u32),
    Trace(bool),
    Flush,
    Release,
    Bootsel,
    Detach {
        ms: u32,
    },
    Fault {
        fault: Fault,
        arg: i64,
    },
    RevokeTest {
        id: LeaseId,
        ep: Ep,
        trial: u32,
    },
}

impl Command {
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let mut w = line.split_ascii_whitespace();
        let word = w.next()?;
        let bit = |s: &str| match s {
            "0" => Some(0),
            "1" => Some(1),
            _ => None,
        };
        let cmd = match word {
            "hello" => Self::Hello,
            "mode" => Self::Mode(Mode {
                rate: Rate::parse(w.next()?)?,
                reporting: Reporting::parse(w.next()?)?,
            }),
            "lease" => Self::Lease {
                token: Token::parse(w.next()?)?,
                ms: w.next()?.parse().ok()?,
                deadline: w.next()?.parse().ok()?,
            },
            "renew" => Self::Renew {
                id: LeaseId::parse(w.next()?)?,
                deadline: w.next()?.parse().ok()?,
            },
            "key" | "button" => {
                let id = LeaseId::parse(w.next()?)?;
                let n = w.next()?.parse().ok()?;
                let control = if word == "key" {
                    Control::Key(n)
                } else {
                    Control::Button(n)
                };
                if !control.valid() {
                    return None;
                }
                Self::Set {
                    id,
                    change: Change {
                        control,
                        value: bit(w.next()?)?,
                    },
                }
            }
            "axis" => Self::Set {
                id: LeaseId::parse(w.next()?)?,
                change: Change {
                    control: Control::Axis,
                    value: w.next()?.parse().ok()?,
                },
            },
            "load" => Self::Load,
            "item" => {
                let at = w.next()?.parse().ok()?;
                let mut changes = [Change {
                    control: Control::Axis,
                    value: 0,
                }; MAX_CHANGES];
                let mut len = 0;
                for token in w.by_ref() {
                    *changes.get_mut(len)? = Change::parse(token)?;
                    len += 1;
                }
                return Item::new(at, changes.get(..len)?).map(Self::Item);
            }
            "arm" => Self::Arm {
                id: LeaseId::parse(w.next()?)?,
                at: w.next()?.parse().ok()?,
            },
            "ping" => Self::Ping(w.next()?.parse().ok()?),
            "trace" => Self::Trace(match w.next()? {
                "on" => true,
                "off" => false,
                _ => return None,
            }),
            "flush" => Self::Flush,
            "release" => Self::Release,
            "bootsel" => Self::Bootsel,
            "detach" => Self::Detach {
                ms: w.next()?.parse().ok()?,
            },
            "fault" => {
                let fault = Fault::parse(w.next()?)?;
                let arg = if fault.takes_arg() {
                    w.next()?.parse().ok()?
                } else {
                    0
                };
                Self::Fault { fault, arg }
            }
            "revoke-test" => Self::RevokeTest {
                id: LeaseId::parse(w.next()?)?,
                ep: Ep::parse(w.next()?)?,
                trial: w.next()?.parse().ok()?,
            },
            _ => return None,
        };
        w.next().is_none().then_some(cmd)
    }

    #[must_use]
    pub fn parse_canonical(line: &str) -> Option<Self> {
        Self::parse(line).filter(|c| writes_back(c, line))
    }

    #[must_use]
    pub const fn holds_input(&self) -> bool {
        matches!(
            self,
            Self::Lease { .. }
                | Self::Renew { .. }
                | Self::Set { .. }
                | Self::Arm { .. }
                | Self::RevokeTest { .. }
        )
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Hello => f.write_str("hello"),
            Self::Mode(m) => write!(f, "mode {} {}", m.rate.name(), m.reporting.name()),
            Self::Lease {
                token,
                ms,
                deadline,
            } => write!(f, "lease {token} {ms} {deadline}"),
            Self::Renew { id, deadline } => write!(f, "renew {id} {deadline}"),
            Self::Set {
                id,
                change:
                    Change {
                        control: Control::Key(u),
                        value,
                    },
            } => write!(f, "key {id} {u} {value}"),
            Self::Set {
                id,
                change:
                    Change {
                        control: Control::Button(n),
                        value,
                    },
            } => write!(f, "button {id} {n} {value}"),
            Self::Set {
                id,
                change:
                    Change {
                        control: Control::Axis,
                        value,
                    },
            } => write!(f, "axis {id} {value}"),
            Self::Load => f.write_str("load"),
            Self::Item(item) => {
                write!(f, "item {}", item.at)?;
                item.changes().iter().try_for_each(|c| write!(f, " {c}"))
            }
            Self::Arm { id, at } => write!(f, "arm {id} {at}"),
            Self::Ping(n) => write!(f, "ping {n}"),
            Self::Trace(on) => f.write_str(if on { "trace on" } else { "trace off" }),
            Self::Flush => f.write_str("flush"),
            Self::Release => f.write_str("release"),
            Self::Bootsel => f.write_str("bootsel"),
            Self::Detach { ms } => write!(f, "detach {ms}"),
            Self::Fault { fault, arg } if fault.takes_arg() => {
                write!(f, "fault {} {arg}", fault.name())
            }
            Self::Fault { fault, .. } => write!(f, "fault {}", fault.name()),
            Self::RevokeTest { id, ep, trial } => {
                write!(f, "revoke-test {id} {} {trial}", ep.name())
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct Line {
    buf: [u8; MAX_LINE + 1],
    len: usize,
}

impl Line {
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.buf.get(..self.len).unwrap_or(&[])
    }

    #[must_use]
    pub fn text(&self) -> &str {
        let text = self.buf.get(..self.len.saturating_sub(1)).unwrap_or(&[]);
        core::str::from_utf8(text).unwrap_or_default()
    }
}

impl fmt::Debug for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.text(), f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overlong;

impl fmt::Display for Overlong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the command's line passes {MAX_LINE} bytes")
    }
}

struct Fill<'a> {
    line: &'a mut Line,
}

impl fmt::Write for Fill<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.line.len + s.len();
        if end > MAX_LINE {
            return Err(fmt::Error);
        }
        let dst = self
            .line
            .buf
            .get_mut(self.line.len..end)
            .ok_or(fmt::Error)?;
        dst.copy_from_slice(s.as_bytes());
        self.line.len = end;
        Ok(())
    }
}

pub fn encode(command: &Command) -> Result<Line, Overlong> {
    let mut line = Line {
        buf: [0; MAX_LINE + 1],
        len: 0,
    };
    fmt::write(&mut Fill { line: &mut line }, format_args!("{command}")).map_err(|_| Overlong)?;
    let lf = line.buf.get_mut(line.len).ok_or(Overlong)?;
    *lf = b'\n';
    line.len += 1;
    Ok(line)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Malformed {
    Tab,
    TwoSpaces,
    LeadingSpace,
    TrailingSpace,
    LeadingZero,
    PlusSign,
    NonAsciiSpace,
    CrInside,
    CrBeforeLf,
    EmptyLine,
    Nul,
    NotUtf8,
    Overlong,
}

const OVERLONG_LINE: [u8; MAX_LINE + 2] = {
    let mut b = [b'a'; MAX_LINE + 2];
    b[MAX_LINE + 1] = b'\n';
    b
};

impl Malformed {
    pub const ALL: [Self; 13] = [
        Self::Tab,
        Self::TwoSpaces,
        Self::LeadingSpace,
        Self::TrailingSpace,
        Self::LeadingZero,
        Self::PlusSign,
        Self::NonAsciiSpace,
        Self::CrInside,
        Self::CrBeforeLf,
        Self::EmptyLine,
        Self::Nul,
        Self::NotUtf8,
        Self::Overlong,
    ];

    #[must_use]
    pub const fn bytes(self) -> &'static [u8] {
        match self {
            Self::Tab => b"ping\t1\n",
            Self::TwoSpaces => b"ping  1\n",
            Self::LeadingSpace => b" ping 1\n",
            Self::TrailingSpace => b"ping 1 \n",
            Self::LeadingZero => b"ping 01\n",
            Self::PlusSign => b"ping +1\n",
            Self::NonAsciiSpace => b"ping\xc2\xa01\n",
            Self::CrInside => b"ping\r1\n",
            Self::CrBeforeLf => b"ping 1\r\n",
            Self::EmptyLine => b"\n",
            Self::Nul => b"ping 1\0\n",
            Self::NotUtf8 => b"ping \xff\n",
            Self::Overlong => &OVERLONG_LINE,
        }
    }

    #[must_use]
    pub const fn answer(self) -> Error {
        match self {
            Self::Overlong => Error::Overlong,
            _ => Error::Syntax,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Tab => "tab",
            Self::TwoSpaces => "two-spaces",
            Self::LeadingSpace => "leading-space",
            Self::TrailingSpace => "trailing-space",
            Self::LeadingZero => "leading-zero",
            Self::PlusSign => "plus-sign",
            Self::NonAsciiSpace => "non-ascii-space",
            Self::CrInside => "cr-inside",
            Self::CrBeforeLf => "cr-before-lf",
            Self::EmptyLine => "empty-line",
            Self::Nul => "nul",
            Self::NotUtf8 => "not-utf8",
            Self::Overlong => "overlong",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Syntax,
    Overlong,
    Lease(Refusal),
    Pattern,
    Playing,
    Unidentified,
    NoFaults,
    Mode,
}

const ERRORS: [Error; 14] = [
    Error::Syntax,
    Error::Overlong,
    Error::Lease(Refusal::BadLength),
    Error::Lease(Refusal::Stale),
    Error::Lease(Refusal::Session),
    Error::Lease(Refusal::Held),
    Error::Lease(Refusal::NoLease),
    Error::Lease(Refusal::WrongId),
    Error::Lease(Refusal::Armed),
    Error::Pattern,
    Error::Playing,
    Error::Unidentified,
    Error::NoFaults,
    Error::Mode,
];

impl Error {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Syntax => "syntax",
            Self::Overlong => "overlong",
            Self::Lease(Refusal::BadLength) => "bad-length",
            Self::Lease(Refusal::Stale) => "stale",
            Self::Lease(Refusal::Session) => "session",
            Self::Lease(Refusal::Held) => "held",
            Self::Lease(Refusal::NoLease) => "no-lease",
            Self::Lease(Refusal::WrongId) => "wrong-id",
            Self::Lease(Refusal::Armed) => "armed",
            Self::Pattern => "pattern",
            Self::Playing => "playing",
            Self::Unidentified => "unidentified",
            Self::NoFaults => "no-faults",
            Self::Mode => "mode",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        ERRORS.into_iter().find(|e| e.name() == s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hello<'a> {
    pub version: u32,
    pub build: &'a str,
    pub mode: Mode,
    pub lease: Option<u32>,
    pub armed: bool,
    pub reason: Reason,
    pub boot: Cause,
    pub count: u8,
    pub identified: bool,
    pub faults: bool,
    pub quiet: bool,
    pub session: Option<Token>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer<'a> {
    Ok,
    Err(Error),
    Hello(Hello<'a>),
    Pong { n: u32, at: u64 },
    Leased { id: LeaseId, deadline: u64 },
}

impl fmt::Display for Answer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ok => f.write_str("ok"),
            Self::Err(e) => write!(f, "err {}", e.name()),
            Self::Hello(h) => {
                write!(
                    f,
                    "hello {} build {} mode {} lease ",
                    h.version,
                    h.build,
                    h.mode.byte()
                )?;
                match h.lease {
                    Some(n) => write!(f, "{n}")?,
                    None => f.write_str("-")?,
                }
                write!(
                    f,
                    " armed {} reason {} boot {} count {} identified {} faults {} quiet {} session ",
                    u8::from(h.armed),
                    h.reason.name(),
                    h.boot.name(),
                    h.count,
                    u8::from(h.identified),
                    u8::from(h.faults),
                    u8::from(h.quiet),
                )?;
                match h.session {
                    Some(token) => write!(f, "{token}"),
                    None => f.write_str("-"),
                }
            }
            Self::Pong { n, at } => write!(f, "pong {n} {at}"),
            Self::Leased { id, deadline } => write!(f, "lease {id} {deadline}"),
        }
    }
}

impl<'a> Answer<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let flag = |s: &str| match s {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        };
        let mut v = line.split_ascii_whitespace();
        let a = match v.next()? {
            "ok" => Self::Ok,
            "err" => Self::Err(Error::parse(v.next()?)?),
            "pong" => Self::Pong {
                n: v.next()?.parse().ok()?,
                at: v.next()?.parse().ok()?,
            },
            "lease" => Self::Leased {
                id: LeaseId::parse(v.next()?)?,
                deadline: v.next()?.parse().ok()?,
            },
            "hello" => {
                let version = v.next()?.parse().ok()?;
                if version != VERSION {
                    return None;
                }
                let mut field = |name: &str| {
                    (v.next()? == name).then_some(())?;
                    v.next()
                };
                let build = field("build")?;
                let mode = Mode::from_byte(field("mode")?.parse().ok()?)?;
                let lease = match field("lease")? {
                    "-" => None,
                    n => Some(n.parse().ok()?),
                };
                let armed = flag(field("armed")?)?;
                let reason = Reason::parse(field("reason")?)?;
                let boot = Cause::parse(field("boot")?)?;
                let count = field("count")?.parse().ok()?;
                let identified = flag(field("identified")?)?;
                let faults = flag(field("faults")?)?;
                let quiet = flag(field("quiet")?)?;
                let session = match field("session")? {
                    "-" => None,
                    token => Some(Token::parse(token)?),
                };
                Self::Hello(Hello {
                    version,
                    build,
                    mode,
                    lease,
                    armed,
                    reason,
                    boot,
                    count,
                    identified,
                    faults,
                    quiet,
                    session,
                })
            }
            _ => return None,
        };
        v.next().is_none().then_some(a)
    }

    #[must_use]
    pub fn parse_canonical(line: &'a str) -> Option<Self> {
        Self::parse(line).filter(|a| writes_back(a, line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::{Body, Record, TrialRun};

    fn ch(control: Control, value: u8) -> Change {
        Change { control, value }
    }

    const TOKEN: Token = Token {
        boot: 0x0123_4567_89ab_cdef,
        count: 2,
    };
    const ID: LeaseId = LeaseId { token: TOKEN, n: 4 };
    const LARGEST_TOKEN: Token = Token {
        boot: u64::MAX,
        count: u32::MAX,
    };
    const LARGEST_ID: LeaseId = LeaseId {
        token: LARGEST_TOKEN,
        n: u32::MAX,
    };

    fn commands() -> Vec<Command> {
        let item = Item::new(
            125_000,
            &[
                ch(Control::Button(1), 1),
                ch(Control::Axis, 200),
                ch(Control::Button(16), 0),
            ],
        )
        .unwrap();
        vec![
            Command::Hello,
            Command::Mode(Mode {
                rate: Rate::Hz125,
                reporting: Reporting::Continuous,
            }),
            Command::Lease {
                token: TOKEN,
                ms: 30_000,
                deadline: 5_000_000,
            },
            Command::Renew {
                id: ID,
                deadline: u64::MAX,
            },
            Command::Set {
                id: ID,
                change: ch(Control::Key(0xE1), 1),
            },
            Command::Set {
                id: ID,
                change: ch(Control::Button(16), 0),
            },
            Command::Set {
                id: ID,
                change: ch(Control::Axis, 255),
            },
            Command::Load,
            Command::Item(item),
            Command::Arm { id: ID, at: 0 },
            Command::Ping(9),
            Command::Trace(true),
            Command::Trace(false),
            Command::Flush,
            Command::Release,
            Command::Bootsel,
            Command::Detach { ms: 500 },
            Command::Fault {
                fault: Fault::Hang,
                arg: 0,
            },
            Command::Fault {
                fault: Fault::PongOffset,
                arg: -50_000,
            },
            Command::RevokeTest {
                id: ID,
                ep: Ep::Pad,
                trial: 20,
            },
            Command::RevokeTest {
                id: ID,
                ep: Ep::Keyboard,
                trial: 1,
            },
        ]
    }

    #[test]
    fn commands_round_trip_through_their_lines() {
        for c in commands() {
            let line = encode(&c).unwrap();
            assert_eq!(line.as_bytes().last(), Some(&b'\n'));
            assert_eq!(line.text(), c.to_string());
            assert_eq!(Command::parse_canonical(line.text()), Some(c), "{line:?}");
        }
    }

    #[test]
    fn malformed_commands_are_refused() {
        let id = ID.to_string();
        for line in [
            "".to_owned(),
            "hello there".to_owned(),
            format!("key {id} 128 1"),
            format!("key {id} 26 2"),
            format!("button {id} 0 1"),
            format!("button {id} 17 1"),
            "mode 500 change".to_owned(),
            "item 5".to_owned(),
            "item 5 k26+ b1+".to_owned(),
            "item 5 b1+ b1-".to_owned(),
            "item 5 b1+ b2+ b3+ b4+ b5+ b6+ b7+ b8+ b9+".to_owned(),
            "fault drop-item".to_owned(),
            "trace maybe".to_owned(),
            format!("revoke-test {id} x 1"),
            format!("revoke-test {id} p"),
            format!("revoke-test {id} k 1 2"),
        ] {
            assert_eq!(Command::parse(&line), None, "{line:?}");
        }
        assert!(Command::parse("item 5 b1+ b2+ b3+ b4+ b5+ b6+ b7+ b8+").is_some());
    }

    #[test]
    fn only_the_canonical_form_parses() {
        for c in commands() {
            let line = c.to_string();
            assert_eq!(Command::parse_canonical(&line), Some(c), "{line}");
        }
        assert_eq!(
            Command::parse_canonical("fault pong-offset -50000"),
            Some(Command::Fault {
                fault: Fault::PongOffset,
                arg: -50_000
            })
        );
        for case in Malformed::ALL {
            let bytes = case.bytes();
            let line = bytes.strip_suffix(b"\n").unwrap();
            if let Ok(text) = core::str::from_utf8(line) {
                assert_eq!(Command::parse_canonical(text), None, "{case:?}");
            }
        }
        let token = TOKEN.to_string();
        let id = ID.to_string();
        for line in [
            "ping 007".to_owned(),
            "ping +7".to_owned(),
            "ping -0".to_owned(),
            "lease 250 5000".to_owned(),
            format!("lease {token} 0250 5000"),
            "renew 4".to_owned(),
            format!("renew {token}:4 5 6"),
            format!("renew {token}:04 5"),
            "button 1 1".to_owned(),
            format!("button {id} 1 1 "),
            format!("lease {} 250 5000", token.to_uppercase()),
            format!("lease {}0 250 5000", token),
            "fault pong-offset +50000".to_owned(),
            "fault pong-offset -0".to_owned(),
            "item 05 b1+".to_owned(),
            "item 5 b01+".to_owned(),
            "item 5 x+3".to_owned(),
        ] {
            assert_eq!(Command::parse_canonical(&line), None, "{line:?}");
        }
        assert!(Command::parse_canonical(&format!("lease {token} 250 5000")).is_some());
        assert!(Command::parse_canonical(&format!("button {id} 1 1")).is_some());
        assert!(Command::parse_canonical("item 5 x3").is_some());
    }

    #[test]
    fn every_command_at_its_largest_fits_a_line() {
        let keys: Vec<Change> = (0..MAX_CHANGES)
            .map(|i| ch(Control::Key(100 + u8::try_from(i).unwrap()), 1))
            .collect();
        let largest = [
            Command::Mode(Mode {
                rate: Rate::Hz1000,
                reporting: Reporting::Continuous,
            }),
            Command::Lease {
                token: LARGEST_TOKEN,
                ms: u32::MAX,
                deadline: u64::MAX,
            },
            Command::Renew {
                id: LARGEST_ID,
                deadline: u64::MAX,
            },
            Command::Set {
                id: LARGEST_ID,
                change: ch(Control::Key(0xE7), 1),
            },
            Command::Set {
                id: LARGEST_ID,
                change: ch(Control::Button(16), 1),
            },
            Command::Set {
                id: LARGEST_ID,
                change: ch(Control::Axis, 255),
            },
            Command::Item(Item::new(u64::MAX, &keys).unwrap()),
            Command::Arm {
                id: LARGEST_ID,
                at: u64::MAX,
            },
            Command::Ping(u32::MAX),
            Command::Detach { ms: u32::MAX },
            Command::Fault {
                fault: Fault::PongOffset,
                arg: i64::MIN,
            },
            Command::Fault {
                fault: Fault::EveryOtherPoll,
                arg: 0,
            },
            Command::RevokeTest {
                id: LARGEST_ID,
                ep: Ep::Keyboard,
                trial: u32::MAX,
            },
        ];
        for c in largest {
            let line = encode(&c).unwrap_or_else(|e| panic!("{c}: {e}"));
            assert!(line.text().len() <= MAX_LINE, "{line:?}");
            assert_eq!(Command::parse_canonical(line.text()), Some(c), "{line:?}");
        }
    }

    #[test]
    fn only_the_lease_commands_hold_input() {
        for c in commands() {
            let word = c.to_string();
            let word = word.split(' ').next().unwrap();
            let holds = matches!(
                word,
                "lease" | "renew" | "key" | "button" | "axis" | "arm" | "revoke-test"
            );
            assert_eq!(c.holds_input(), holds, "{c}");
        }
    }

    fn hello() -> Hello<'static> {
        Hello {
            version: VERSION,
            build: "0123abcd",
            mode: Mode {
                rate: Rate::Hz125,
                reporting: Reporting::OnChange,
            },
            lease: Some(3),
            armed: true,
            reason: Reason::Unconfigured,
            boot: Cause::Watchdog,
            count: 1,
            identified: true,
            faults: true,
            quiet: false,
            session: Some(TOKEN),
        }
    }

    #[test]
    fn answers_round_trip_through_their_lines() {
        let hello = hello();
        let answers = [
            Answer::Ok,
            Answer::Err(Error::Lease(Refusal::WrongId)),
            Answer::Err(Error::Lease(Refusal::Stale)),
            Answer::Err(Error::Lease(Refusal::Session)),
            Answer::Err(Error::Unidentified),
            Answer::Err(Error::Overlong),
            Answer::Err(Error::Mode),
            Answer::Hello(hello),
            Answer::Hello(Hello {
                lease: None,
                faults: false,
                quiet: true,
                session: None,
                ..hello
            }),
            Answer::Pong { n: 7, at: u64::MAX },
            Answer::Leased {
                id: ID,
                deadline: 30_000_000,
            },
        ];
        for a in answers {
            let line = a.to_string();
            assert!(line.len() < MAX_ANSWER, "{line}");
            assert_eq!(Answer::parse_canonical(&line), Some(a), "{line}");
        }
        for e in ERRORS {
            assert_eq!(Error::parse(e.name()), Some(e));
        }
        assert_eq!(
            Answer::parse_canonical("T 1 p 2 R 3 H 4"),
            None,
            "a trace record"
        );
        assert_eq!(Answer::parse_canonical("ok then"), None);
    }

    #[test]
    fn a_non_canonical_answer_is_malformed() {
        let hello = Answer::Hello(hello()).to_string();
        let leased = Answer::Leased {
            id: ID,
            deadline: 30_000_000,
        }
        .to_string();
        let mut bad = vec![
            "ok ".to_owned(),
            " ok".to_owned(),
            "ok\r".to_owned(),
            "err  stale".to_owned(),
            "pong 07 5".to_owned(),
            "pong 7 +5".to_owned(),
            "pong\t7 5".to_owned(),
            hello.replace(" count 1 ", " count 01 "),
            hello.replace(" faults 1 ", " faults  1 "),
            leased.replace(":4 ", ":04 "),
            leased.replace(" 30000000", " +30000000"),
        ];
        bad.push(format!("{hello} "));
        for line in &bad {
            assert_eq!(Answer::parse_canonical(line), None, "{line:?}");
        }
        for line in &bad {
            assert!(Answer::parse(line).is_some(), "{line:?}");
        }
        let upper = hello.replace(&TOKEN.to_string(), &TOKEN.to_string().to_uppercase());
        assert_eq!(Answer::parse_canonical(&upper), None, "{upper}");
    }

    #[test]
    fn every_answer_and_record_at_its_largest_fits_with_its_line_feed() {
        const HANG: &str = " hang 18446744073709551615 18446744073709551615";
        let build = "0123456789ab-dirty-faults";
        assert_eq!(build.len(), 25);
        let hello = Answer::Hello(Hello {
            version: u32::MAX,
            build,
            mode: Mode {
                rate: Rate::Hz125,
                reporting: Reporting::Continuous,
            },
            lease: Some(u32::MAX),
            armed: true,
            reason: Reason::Unconfigured,
            boot: Cause::PowerOn,
            count: u8::MAX,
            identified: true,
            faults: true,
            quiet: true,
            session: Some(LARGEST_TOKEN),
        })
        .to_string();
        let mut lines = vec![
            format!("{hello}{HANG}"),
            Answer::Leased {
                id: LARGEST_ID,
                deadline: u64::MAX,
            }
            .to_string(),
            Answer::Pong {
                n: u32::MAX,
                at: u64::MAX,
            }
            .to_string(),
        ];
        lines.extend(ERRORS.map(|e| Answer::Err(e).to_string()));
        let (n, seq, at) = (u32::MAX, u32::MAX, u64::MAX);
        let ep = Ep::Keyboard;
        for body in [
            Body::Handoff {
                ep,
                seq,
                ready: at,
                handoff: at,
            },
            Body::Completion { ep, seq, at },
            Body::Revoked {
                ep,
                seq,
                available: true,
                len: u16::MAX,
                at,
            },
            Body::Unacknowledged { ep, seq, at },
            Body::Dropped { ep, seq, at },
            Body::Trial(TrialRun {
                ep,
                trial: u32::MAX,
                k0: seq,
                k1: seq,
                probe: at,
            }),
            Body::Lost { count: u32::MAX },
            Body::Pending { ep, seq },
            Body::Flushed,
        ] {
            lines.push(Record { n, body }.to_string());
        }
        for line in lines {
            assert!(line.len() < MAX_ANSWER, "{} bytes: {line}", line.len());
        }
        assert!(format!("{hello}{HANG}").len() >= MAX_LINE);
    }

    #[test]
    fn a_hello_of_another_version_is_refused() {
        let hello = Answer::Hello(Hello {
            version: VERSION,
            build: "b",
            mode: Mode {
                rate: Rate::Hz1000,
                reporting: Reporting::OnChange,
            },
            lease: None,
            armed: false,
            reason: Reason::None,
            boot: Cause::PowerOn,
            count: 0,
            identified: false,
            faults: false,
            quiet: true,
            session: None,
        })
        .to_string();
        assert!(Answer::parse_canonical(&hello).is_some());
        let other = hello.replacen(
            &format!("hello {VERSION} "),
            &format!("hello {} ", VERSION - 1),
            1,
        );
        assert_ne!(other, hello);
        assert_eq!(Answer::parse_canonical(&other), None);
    }

    #[test]
    fn a_token_is_24_lowercase_hex_digits() {
        assert_eq!(TOKEN.to_string(), "0123456789abcdef00000002");
        assert_eq!(Token::parse("0123456789abcdef00000002"), Some(TOKEN));
        for s in [
            "0123456789ABCDEF00000002",
            "0123456789abcdef0000002",
            "0123456789abcdef000000002",
            "+123456789abcdef00000002",
            "0123456789abcdef0000000g",
        ] {
            assert_eq!(Token::parse(s), None, "{s}");
        }
        assert_eq!(ID.to_string(), "0123456789abcdef00000002:4");
        assert_eq!(LeaseId::parse("0123456789abcdef00000002:4"), Some(ID));
    }
}
