pub const PROTOCOL: u32 = 5;

pub const MAX_FRAME: usize = 8_192;

pub const MAX_TEXT: usize = 4_096;

/// Windows gives a handle's path whatever its access (`GetFinalPathNameByHandleW`):
/// the worker can learn where a video lies; its AppContainer keeps it from opening it.
pub const FILE_ACCESS: u32 = 0x0001;

pub const SECTION_ACCESS: u32 = 0x0006;

pub const EVENT_ACCESS: u32 = 0x0010_0000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Open {
        player: u8,
        file: u64,
    },
    Play {
        player: u8,
        section: u64,
        event: u64,
        looping: bool,
    },
    Seek {
        player: u8,
        run: u64,
        at: i64,
        to: SeekTo,
    },
    Close {
        player: u8,
    },
    Quit,
    #[cfg(feature = "dev-tools")]
    Fire,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekTo {
    From,
    Landing,
}

impl SeekTo {
    const fn byte(self) -> u8 {
        match self {
            Self::From => 0,
            Self::Landing => 1,
        }
    }
}

pub const NO_COMMAND: u32 = 0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Hello {
        protocol: u32,
        version: String,
        configuration: String,
    },
    Probed {
        id: u32,
        player: u8,
        width: u32,
        height: u32,
        duration: i64,
        matrix: Matrix,
        range: Range,
        codec: String,
        container: String,
    },
    Refused {
        id: u32,
        player: u8,
        why: Refusal,
        code: i32,
    },
    Rejected {
        id: u32,
        player: u8,
        code: i32,
    },
    Playing {
        id: u32,
        player: u8,
    },
    Sought {
        id: u32,
        player: u8,
        run: u64,
        landed: Option<i64>,
        attempts: u8,
        open_end: bool,
    },
    Ended {
        player: u8,
        run: u64,
    },
    Failed {
        player: u8,
        why: Failure,
        code: i32,
    },
    Closed {
        id: u32,
        player: u8,
    },
    Log {
        text: String,
    },
    Beat,
    #[cfg(feature = "dev-tools")]
    Fired {
        qpc: i64,
    },
}

pub const BEAT_INTERVAL_MS: u64 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Matrix {
    Bt709,
    Bt601,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Range {
    Limited,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Read,
    Container,
    NoVideo,
    Codec,
    Size,
    Decoder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Ring,
    Read,
    Memory,
    Decode,
    Seek,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Malformed {
    #[error("a frame of {0} bytes")]
    Length(usize),
    #[error("an unknown tag {0}")]
    Tag(u8),
    #[error("a message cut short")]
    Short,
    #[error("{0} bytes after the message")]
    Trailing(usize),
    #[error("a string field that is not text")]
    Text,
    #[error("an unknown reason {0}")]
    Reason(u8),
}

const OPEN: u8 = 1;
const PLAY: u8 = 2;
const SEEK: u8 = 3;
const CLOSE: u8 = 4;
const QUIT: u8 = 5;
#[cfg(feature = "dev-tools")]
const FIRE: u8 = 6;
#[cfg(feature = "dev-tools")]
const LAST_COMMAND: u8 = FIRE;
#[cfg(not(feature = "dev-tools"))]
const LAST_COMMAND: u8 = QUIT;

const HELLO: u8 = 64;
const PROBED: u8 = 65;
const REFUSED: u8 = 66;
const PLAYING: u8 = 67;
const SOUGHT: u8 = 68;
const ENDED: u8 = 69;
const FAILED: u8 = 70;
const CLOSED: u8 = 71;
const LOG: u8 = 72;
const REJECTED: u8 = 73;
const BEAT: u8 = 74;
#[cfg(feature = "dev-tools")]
const FIRED: u8 = 75;

const MATRICES: [Matrix; 2] = [Matrix::Bt709, Matrix::Bt601];
const RANGES: [Range; 2] = [Range::Limited, Range::Full];
const REFUSALS: [Refusal; 6] = [
    Refusal::Read,
    Refusal::Container,
    Refusal::NoVideo,
    Refusal::Codec,
    Refusal::Size,
    Refusal::Decoder,
];
const FAILURES: [Failure; 5] = [
    Failure::Ring,
    Failure::Read,
    Failure::Memory,
    Failure::Decode,
    Failure::Seek,
];

fn code<T: PartialEq>(all: &[T], v: &T) -> u8 {
    all.iter()
        .position(|a| a == v)
        .and_then(|i| u8::try_from(i).ok())
        .unwrap_or(u8::MAX)
}

impl Command {
    #[must_use]
    pub fn encode(&self, id: u32) -> Vec<u8> {
        let mut b = Bytes::default();
        match *self {
            Self::Open { player, file } => b.u8(OPEN).u32(id).u8(player).u64(file),
            Self::Play {
                player,
                section,
                event,
                looping,
            } => b
                .u8(PLAY)
                .u32(id)
                .u8(player)
                .u64(section)
                .u64(event)
                .u8(u8::from(looping)),
            Self::Seek {
                player,
                run,
                at,
                to,
            } => b.u8(SEEK).u32(id).u8(player).u64(run).i64(at).u8(to.byte()),
            Self::Close { player } => b.u8(CLOSE).u32(id).u8(player),
            Self::Quit => b.u8(QUIT).u32(id),
            #[cfg(feature = "dev-tools")]
            Self::Fire => b.u8(FIRE).u32(id),
        };
        b.0
    }

    pub fn decode(message: &[u8]) -> Result<(u32, Self), Malformed> {
        let mut r = Fields::new(message)?;
        let tag = r.u8()?;
        if !(OPEN..=LAST_COMMAND).contains(&tag) {
            return Err(Malformed::Tag(tag));
        }
        let id = r.u32()?;
        let command = match tag {
            OPEN => Self::Open {
                player: r.u8()?,
                file: r.u64()?,
            },
            PLAY => Self::Play {
                player: r.u8()?,
                section: r.u64()?,
                event: r.u64()?,
                looping: r.flag()?,
            },
            SEEK => Self::Seek {
                player: r.u8()?,
                run: r.u64()?,
                at: r.i64()?,
                to: if r.flag()? {
                    SeekTo::Landing
                } else {
                    SeekTo::From
                },
            },
            CLOSE => Self::Close { player: r.u8()? },
            QUIT => Self::Quit,
            #[cfg(feature = "dev-tools")]
            FIRE => Self::Fire,
            tag => return Err(Malformed::Tag(tag)),
        };
        r.end()?;
        Ok((id, command))
    }
}

impl Reply {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut b = Bytes::default();
        match self {
            Self::Hello {
                protocol,
                version,
                configuration,
            } => b.u8(HELLO).u32(*protocol).texts(&[version, configuration]),
            Self::Probed {
                id,
                player,
                width,
                height,
                duration,
                matrix,
                range,
                codec,
                container,
            } => b
                .u8(PROBED)
                .u32(*id)
                .u8(*player)
                .u32(*width)
                .u32(*height)
                .i64(*duration)
                .u8(code(&MATRICES, matrix))
                .u8(code(&RANGES, range))
                .texts(&[codec, container]),
            Self::Refused {
                id,
                player,
                why,
                code: err,
            } => b
                .u8(REFUSED)
                .u32(*id)
                .u8(*player)
                .u8(code(&REFUSALS, why))
                .i32(*err),
            Self::Rejected {
                id,
                player,
                code: err,
            } => b.u8(REJECTED).u32(*id).u8(*player).i32(*err),
            Self::Playing { id, player } => b.u8(PLAYING).u32(*id).u8(*player),
            Self::Sought {
                id,
                player,
                run,
                landed,
                attempts,
                open_end,
            } => b
                .u8(SOUGHT)
                .u32(*id)
                .u8(*player)
                .u64(*run)
                .landing(*landed)
                .u8(*attempts)
                .u8(u8::from(*open_end)),
            Self::Ended { player, run } => b.u8(ENDED).u8(*player).u64(*run),
            Self::Failed {
                player,
                why,
                code: err,
            } => b.u8(FAILED).u8(*player).u8(code(&FAILURES, why)).i32(*err),
            Self::Closed { id, player } => b.u8(CLOSED).u32(*id).u8(*player),
            Self::Log { text } => b.u8(LOG).texts(&[text]),
            Self::Beat => b.u8(BEAT),
            #[cfg(feature = "dev-tools")]
            Self::Fired { qpc } => b.u8(FIRED).i64(*qpc),
        };
        b.0
    }

    pub fn decode(message: &[u8]) -> Result<Self, Malformed> {
        let mut r = Fields::new(message)?;
        let reply = match r.u8()? {
            HELLO => Self::Hello {
                protocol: r.u32()?,
                version: r.text()?,
                configuration: r.text()?,
            },
            PROBED => Self::Probed {
                id: r.u32()?,
                player: r.u8()?,
                width: r.u32()?,
                height: r.u32()?,
                duration: r.i64()?,
                matrix: r.reason(&MATRICES)?,
                range: r.reason(&RANGES)?,
                codec: r.text()?,
                container: r.text()?,
            },
            REFUSED => Self::Refused {
                id: r.u32()?,
                player: r.u8()?,
                why: r.reason(&REFUSALS)?,
                code: r.i32()?,
            },
            REJECTED => Self::Rejected {
                id: r.u32()?,
                player: r.u8()?,
                code: r.i32()?,
            },
            PLAYING => Self::Playing {
                id: r.u32()?,
                player: r.u8()?,
            },
            SOUGHT => Self::Sought {
                id: r.u32()?,
                player: r.u8()?,
                run: r.u64()?,
                landed: r.landing()?,
                attempts: r.u8()?,
                open_end: r.flag()?,
            },
            ENDED => Self::Ended {
                player: r.u8()?,
                run: r.u64()?,
            },
            FAILED => Self::Failed {
                player: r.u8()?,
                why: r.reason(&FAILURES)?,
                code: r.i32()?,
            },
            CLOSED => Self::Closed {
                id: r.u32()?,
                player: r.u8()?,
            },
            LOG => Self::Log { text: r.text()? },
            BEAT => Self::Beat,
            #[cfg(feature = "dev-tools")]
            FIRED => Self::Fired { qpc: r.i64()? },
            tag => return Err(Malformed::Tag(tag)),
        };
        r.end()?;
        Ok(reply)
    }
}

#[must_use]
pub fn frame(message: &[u8]) -> Option<Vec<u8>> {
    if message.is_empty() || message.len() > MAX_FRAME {
        return None;
    }
    let len = u16::try_from(message.len()).ok()?;
    let mut out = Vec::with_capacity(message.len() + 2);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(message);
    Some(out)
}

pub fn frame_len(prefix: [u8; 2]) -> Result<usize, Malformed> {
    let len = usize::from(u16::from_le_bytes(prefix));
    if len == 0 || len > MAX_FRAME {
        return Err(Malformed::Length(len));
    }
    Ok(len)
}

#[derive(Default)]
struct Bytes(Vec<u8>);

impl Bytes {
    fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }

    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn i32(&mut self, v: i32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn i64(&mut self, v: i64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn landing(&mut self, v: Option<i64>) -> &mut Self {
        match v {
            Some(stamp) => self.u8(1).i64(stamp),
            None => self.u8(0),
        }
    }

    fn texts(&mut self, strings: &[&str]) -> &mut Self {
        for (i, s) in strings.iter().enumerate() {
            let lengths = 2 * (strings.len() - i);
            let room = MAX_FRAME.saturating_sub(self.0.len() + lengths);
            self.text(s, room.min(MAX_TEXT));
        }
        self
    }

    fn text(&mut self, s: &str, max: usize) -> &mut Self {
        let mut end = s.len().min(max);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        let cut = s.get(..end).unwrap_or_default();
        let len = u16::try_from(cut.len()).unwrap_or_default();
        self.0.extend_from_slice(&len.to_le_bytes());
        self.0.extend_from_slice(cut.as_bytes());
        self
    }
}

struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn new(message: &'a [u8]) -> Result<Self, Malformed> {
        if message.is_empty() || message.len() > MAX_FRAME {
            return Err(Malformed::Length(message.len()));
        }
        Ok(Self(message))
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        let (head, rest) = self.0.split_first_chunk::<N>().ok_or(Malformed::Short)?;
        self.0 = rest;
        Ok(*head)
    }

    fn u8(&mut self) -> Result<u8, Malformed> {
        self.take::<1>().map(|[b]| b)
    }

    fn u32(&mut self) -> Result<u32, Malformed> {
        self.take().map(u32::from_le_bytes)
    }

    fn i32(&mut self) -> Result<i32, Malformed> {
        self.take().map(i32::from_le_bytes)
    }

    fn u64(&mut self) -> Result<u64, Malformed> {
        self.take().map(u64::from_le_bytes)
    }

    fn i64(&mut self) -> Result<i64, Malformed> {
        self.take().map(i64::from_le_bytes)
    }

    fn text(&mut self) -> Result<String, Malformed> {
        let len = usize::from(u16::from_le_bytes(self.take()?));
        if len > MAX_TEXT {
            return Err(Malformed::Text);
        }
        let (bytes, rest) = self.0.split_at_checked(len).ok_or(Malformed::Short)?;
        self.0 = rest;
        String::from_utf8(bytes.to_vec()).map_err(|_| Malformed::Text)
    }

    fn flag(&mut self) -> Result<bool, Malformed> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            v => Err(Malformed::Reason(v)),
        }
    }

    fn landing(&mut self) -> Result<Option<i64>, Malformed> {
        if self.flag()? {
            self.i64().map(Some)
        } else {
            Ok(None)
        }
    }

    fn reason<T: Copy>(&mut self, all: &[T]) -> Result<T, Malformed> {
        let v = self.u8()?;
        all.get(usize::from(v)).copied().ok_or(Malformed::Reason(v))
    }

    fn end(self) -> Result<(), Malformed> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Malformed::Trailing(self.0.len()))
        }
    }
}
