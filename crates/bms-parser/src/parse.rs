use std::collections::{BTreeMap, BTreeSet};

use bms_model::{ChartMeta, HeaderValue, JudgmentHeader, JudgmentHeaderName, Lane, LnMode};
use num_bigint::BigInt;
use num_traits::{Signed, Zero};

use crate::branch::Branches;
use crate::decimal::{Rational, header_value, parse_base36, parse_decimal, parse_hex};
use crate::{Labels, Limits, LoadError, Warning, WarningKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectKind {
    Bgm(u16),
    BpmHex(u16),
    BpmRef(u16),
    StopRef(u16),
    Note(Lane, u16),
    Long(Lane, u16),
    Mine(Lane, u16),
}

#[derive(Clone, Copy, Debug)]
pub struct RawObject {
    pub measure: u16,
    pub index: u32,
    pub count: u32,
    pub kind: ObjectKind,
    pub line: usize,
}

#[derive(Clone, Debug)]
pub struct Defined<T> {
    pub value: T,
    pub line: usize,
}

#[derive(Debug, Default)]
pub struct Source {
    pub meta: ChartMeta,
    pub labels: Labels,
    pub bpm: Option<Rational>,
    pub bpm_defs: BTreeMap<u16, Rational>,
    pub stop_defs: BTreeMap<u16, Rational>,
    pub wavs: BTreeMap<u16, Defined<String>>,
    pub lnobj: BTreeSet<u16>,
    pub measure_lengths: BTreeMap<u16, Rational>,
    pub objects: Vec<RawObject>,
    pub random_results: Vec<u32>,
    pub seeded: bool,
    pub warned_lnobj: bool,
    pub warned_lntype: bool,
    pub shown: Vec<RawObject>,
    pub scrolls: Vec<RawObject>,
    pub written_bar: Option<RawObject>,
    pub scroll_defs: BTreeMap<u16, i128>,
    pub bmp: BTreeMap<u16, String>,
    pub bga_base: Vec<RawObject>,
    pub bga_layer: Vec<RawObject>,
    pub poor: BTreeMap<u16, Vec<Option<u16>>>,
    pub texts: BTreeSet<u16>,
    pub text_refs: BTreeSet<u16>,
}

const IGNORED_HEADERS: &[&str] = &[
    "VOLWAV", "COMMENT", "BASEBPM", "CHARFILE", "EXTCHR", "MAKER",
];

const IGNORED_DEFINITIONS: &[&str] = &["BMP", "BGA", "TEXT", "EXRANK"];

const UNSUPPORTED_HEADERS: &[&str] = &[
    "ELSEIF",
    "SWITCH",
    "SETSWITCH",
    "CASE",
    "SKIP",
    "DEF",
    "ENDSW",
];

const SILENT_CHANNELS: &[&str] = &[
    "04", "06", "07", "31", "32", "33", "34", "35", "36", "37", "38", "39",
];

pub fn parse(
    text: &str,
    limits: &Limits,
    seed: u64,
    warnings: &mut Vec<Warning>,
) -> Result<Source, LoadError> {
    let mut source = Source::default();
    let mut branches = Branches::new(seed);
    let mut objects = 0_usize;
    for (i, raw_line) in text.lines().enumerate() {
        let line = i + 1;
        if line > limits.max_lines {
            return Err(LoadError::TooManyLines { line });
        }
        let Some(body) = raw_line.trim().strip_prefix('#') else {
            continue;
        };
        if let Some((measure, channel, data)) = split_channel(body) {
            if !branches.active() {
                continue;
            }
            let measure = u16::try_from(measure)
                .ok()
                .filter(|&m| m <= limits.max_measure)
                .ok_or(LoadError::MeasureOutOfRange { line, measure })?;
            if source.written_bar.is_none_or(|b| b.measure < measure) {
                source.written_bar = Some(RawObject {
                    measure,
                    index: 0,
                    count: 1,
                    kind: ObjectKind::Bgm(0),
                    line,
                });
            }
            parse_channel(
                &mut source,
                limits,
                &mut objects,
                (line, measure, channel),
                data.trim(),
                warnings,
            )?;
        } else {
            let (name, value) = split_header(body);
            let upper = name.to_ascii_uppercase();
            if UNSUPPORTED_HEADERS.contains(&upper.as_str()) {
                return Err(LoadError::Unsupported {
                    line,
                    what: format!("#{upper}"),
                });
            }
            if !branches.directive(&upper, value, line, warnings)? && branches.active() {
                parse_header(&mut source, line, &upper, value, warnings)?;
            }
        }
    }
    (source.random_results, source.seeded) = branches.finish(warnings);
    source.meta.judgment_headers.shrink_to_fit();
    Ok(source)
}

pub fn wav_names(text: &str, limits: &Limits) -> Result<BTreeSet<String>, LoadError> {
    let mut names = BTreeSet::new();
    for (i, raw_line) in text.lines().enumerate() {
        let line = i + 1;
        if line > limits.max_lines {
            return Err(LoadError::TooManyLines { line });
        }
        let Some(body) = raw_line.trim().strip_prefix('#') else {
            continue;
        };
        if split_channel(body).is_some() {
            continue;
        }
        let (name, value) = split_header(body);
        if !value.is_empty() && defined_id(&name.to_ascii_uppercase(), "WAV").is_some() {
            names.insert(value.to_owned());
        }
    }
    Ok(names)
}

fn defined_id(upper: &str, prefix: &str) -> Option<u16> {
    upper
        .strip_prefix(prefix)
        .filter(|rest| rest.len() == 2)
        .and_then(|rest| parse_base36(rest.as_bytes()))
}

pub(crate) fn defines_bga(upper: &str, value: &str) -> bool {
    defined_id(upper, "BMP").is_some() && !value.is_empty()
}

pub fn header_integer(text: &str) -> Option<i32> {
    text.parse().ok()
}

pub(crate) fn sets_difficulty(value: &str) -> bool {
    header_integer(value).is_some()
}

pub fn split_header(body: &str) -> (&str, &str) {
    body.split_once(|c: char| c.is_ascii_whitespace())
        .map_or((body, ""), |(n, v)| (n, v.trim()))
}

pub fn split_channel(body: &str) -> Option<(u32, [u8; 2], &str)> {
    let (head, data) = body.split_once(':')?;
    let head = head.trim_end().as_bytes();
    let (digits, channel) = head.split_last_chunk::<2>()?;
    if digits.len() < 3
        || !digits.iter().all(u8::is_ascii_digit)
        || !channel.iter().all(u8::is_ascii_alphanumeric)
    {
        return None;
    }
    let measure = digits.iter().fold(0_u32, |m, d| {
        m.saturating_mul(10).saturating_add(u32::from(d - b'0'))
    });
    Some((measure, channel.map(|c| c.to_ascii_uppercase()), data))
}

fn lane_of(digit: u8) -> Option<Lane> {
    let index = match digit {
        b'6' => 0,
        b'1'..=b'5' => digit - b'0',
        b'8' | b'9' => digit - b'2',
        _ => return None,
    };
    Lane::new(index)
}

pub fn objects<'a>(
    channel: [u8; 2],
    data: &'a str,
) -> impl Iterator<Item = (u32, Option<u16>)> + 'a {
    let (pairs, _) = data.as_bytes().as_chunks::<2>();
    (0..)
        .zip(pairs)
        .filter(|(_, pair)| *pair != b"00")
        .map(move |(index, pair)| {
            let id = if channel == *b"03" {
                parse_hex(pair.as_slice())
            } else {
                parse_base36(pair.as_slice())
            };
            (index, id)
        })
}

fn parse_channel(
    source: &mut Source,
    limits: &Limits,
    objects: &mut usize,
    (line, measure, channel): (usize, u16, [u8; 2]),
    data: &str,
    warnings: &mut Vec<Warning>,
) -> Result<(), LoadError> {
    let name = String::from_utf8_lossy(&channel).into_owned();
    if channel == *b"02" {
        let length = measure_length(data, line)?;
        source.measure_lengths.insert(measure, length);
        return Ok(());
    }
    let bytes = data.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        warnings.push(Warning {
            line: Some(line),
            kind: WarningKind::OddObjectData,
        });
    }
    let (pairs, _) = bytes.as_chunks::<2>();
    let count = u32::try_from(pairs.len()).map_err(|_| LoadError::TooManyObjects { line })?;
    let mut warned_channel = false;
    for (index, id) in self::objects(channel, data) {
        *objects += 1;
        if *objects > limits.max_objects {
            return Err(LoadError::TooManyObjects { line });
        }
        let Some(id) = id else {
            warnings.push(Warning {
                line: Some(line),
                kind: WarningKind::InvalidObject,
            });
            continue;
        };
        let kind = match channel {
            [b'0', b'1'] => Some(ObjectKind::Bgm(id)),
            [b'0', b'3'] => Some(ObjectKind::BpmHex(id)),
            [b'0', b'8'] => Some(ObjectKind::BpmRef(id)),
            [b'0', b'9'] => Some(ObjectKind::StopRef(id)),
            [b'1', d] => lane_of(d).map(|lane| ObjectKind::Note(lane, id)),
            [b'5', d] => lane_of(d).map(|lane| ObjectKind::Long(lane, id)),
            [b'D', d] => lane_of(d).map(|lane| ObjectKind::Mine(lane, id)),
            [b'2' | b'6' | b'E', b'1'..=b'9'] => {
                return Err(LoadError::Unsupported {
                    line,
                    what: format!("2P lane channel {name}"),
                });
            }
            _ => None,
        };
        let preview = |id| RawObject {
            measure,
            index,
            count,
            kind: ObjectKind::Bgm(id),
            line,
        };
        match channel {
            [b'0', b'4' | b'7'] => source.shown.push(preview(0)),
            [b'3', d] if lane_of(d).is_some() => source.shown.push(preview(0)),
            [b'S', b'C'] => source.scrolls.push(preview(id)),
            _ => {}
        }
        match channel {
            [b'0', b'4'] => source.bga_base.push(preview(id)),
            [b'0', b'7'] => source.bga_layer.push(preview(id)),
            [b'9', b'9'] => {
                source.text_refs.insert(id);
            }
            _ => {}
        }
        match kind {
            Some(kind) => source.objects.push(RawObject {
                measure,
                index,
                count,
                kind,
                line,
            }),
            None => {
                if !warned_channel && !SILENT_CHANNELS.contains(&name.as_str()) {
                    warnings.push(Warning {
                        line: Some(line),
                        kind: WarningKind::IgnoredChannel(name.clone()),
                    });
                }
                warned_channel = true;
            }
        }
    }
    if channel == *b"06"
        && let Some(frames) = poor_frames(pairs)
    {
        source.poor.insert(measure, frames);
    }
    Ok(())
}

fn poor_frames(pairs: &[[u8; 2]]) -> Option<Vec<Option<u16>>> {
    let frames: Vec<Option<u16>> = pairs
        .iter()
        .map(|pair| {
            if pair == b"00" {
                None
            } else {
                parse_base36(pair)
            }
        })
        .collect();
    let mut ids = frames.iter().flatten();
    let first = *ids.next()?;
    if ids.all(|&id| id == first) {
        Some(vec![Some(first)])
    } else {
        Some(frames)
    }
}

fn parse_header(
    source: &mut Source,
    line: usize,
    upper: &str,
    value: &str,
    warnings: &mut Vec<Warning>,
) -> Result<(), LoadError> {
    let invalid =
        |what: &'static str, reason: &'static str| LoadError::InvalidValue { line, what, reason };
    let ignore = |warnings: &mut Vec<Warning>, what: &'static str| {
        warnings.push(Warning {
            line: Some(line),
            kind: WarningKind::IgnoredValue(what),
        });
    };
    match upper {
        "TITLE" => source.meta.title = value.to_owned(),
        "SUBTITLE" => source.labels.subtitle = value.to_owned(),
        "ARTIST" => source.labels.artist = value.to_owned(),
        "SUBARTIST" => source.labels.subartist = value.to_owned(),
        "GENRE" => source.labels.genre = value.to_owned(),
        "STAGEFILE" => source.labels.stagefile = value.to_owned(),
        "BACKBMP" => source.labels.backbmp = value.to_owned(),
        "BANNER" => source.labels.banner = value.to_owned(),
        "PREVIEW" => source.labels.preview = value.to_owned(),
        "PLAYLEVEL" => source.labels.playlevel = value.to_owned(),
        "DIFFICULTY" if sets_difficulty(value) => source.labels.difficulty = value.to_owned(),
        "DIFFICULTY" => {}
        "BPM" => {
            source.bpm = Some(bpm(value, line, "#BPM")?);
        }
        "RANK" | "DEFEXRANK" | "TOTAL" => {
            let (name, what) = match upper {
                "RANK" => (JudgmentHeaderName::Rank, "#RANK"),
                "DEFEXRANK" => (JudgmentHeaderName::DefExRank, "#DEFEXRANK"),
                _ => (JudgmentHeaderName::Total, "#TOTAL"),
            };
            let value = header_value(value);
            if value == HeaderValue::NotANumber {
                warnings.push(Warning {
                    line: Some(line),
                    kind: WarningKind::NotANumber(what),
                });
            }
            source
                .meta
                .judgment_headers
                .push(JudgmentHeader { name, value });
        }
        "LNOBJ" if value.is_empty() => {
            if !std::mem::replace(&mut source.warned_lnobj, true) {
                ignore(warnings, "#LNOBJ");
            }
        }
        "LNOBJ" => match parse_base36(value.as_bytes()).filter(|&id| id != 0) {
            Some(id) => {
                source.lnobj.insert(id);
            }
            None => return Err(invalid("#LNOBJ", "not an object id")),
        },
        "LNTYPE" => {
            let unsupported = || LoadError::Unsupported {
                line,
                what: format!("#LNTYPE {value}"),
            };
            let named = match value.parse::<u32>() {
                Ok(1) => true,
                Ok(0) => false,
                Ok(_) => return Err(unsupported()),
                Err(_) => {
                    let digits = value.strip_prefix('+').unwrap_or(value);
                    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(unsupported());
                    }
                    false
                }
            };
            if !named && !std::mem::replace(&mut source.warned_lntype, true) {
                ignore(warnings, "#LNTYPE");
            }
        }
        "LNMODE" => {
            source.meta.ln_mode = Some(match value {
                "1" => LnMode::Ln,
                "2" => LnMode::Cn,
                "3" => LnMode::Hcn,
                _ => {
                    return Err(LoadError::Unsupported {
                        line,
                        what: format!("#LNMODE {value}"),
                    });
                }
            });
        }
        "PLAYER" => {
            if value != "1" {
                warnings.push(Warning {
                    line: Some(line),
                    kind: WarningKind::PlayerNotOne,
                });
            }
        }
        _ if defines_bga(upper, value) => {
            source.labels.bga = true;
            if let Some(id) = defined_id(upper, "BMP") {
                source.bmp.insert(id, value.to_owned());
            }
        }
        _ if let Some(id) = defined_id(upper, "TEXT") => {
            if value.is_empty() {
                source.texts.remove(&id);
            } else {
                source.texts.insert(id);
            }
        }
        _ if IGNORED_HEADERS.contains(&upper)
            || IGNORED_DEFINITIONS
                .iter()
                .any(|prefix| defined_id(upper, prefix).is_some()) => {}
        _ => {
            if let Some(id) = defined_id(upper, "BPM") {
                source.bpm_defs.insert(id, bpm(value, line, "#BPMxx")?);
            } else if let Some(id) = defined_id(upper, "STOP") {
                let v = parse_decimal(value).map_err(|e| invalid("#STOPxx", e.reason()))?;
                if v.is_negative() {
                    return Err(LoadError::Unsupported {
                        line,
                        what: format!("negative #{upper}"),
                    });
                }
                source.stop_defs.insert(id, v);
            } else if let Some(id) = defined_id(upper, "SCROLL") {
                if let Some(v) = header_value(value).number() {
                    source.scroll_defs.insert(id, v);
                }
                warnings.push(Warning {
                    line: Some(line),
                    kind: WarningKind::UnknownHeader(upper.to_owned()),
                });
            } else if let Some(id) = defined_id(upper, "WAV") {
                source.wavs.insert(
                    id,
                    Defined {
                        value: value.to_owned(),
                        line,
                    },
                );
            } else {
                warnings.push(Warning {
                    line: Some(line),
                    kind: WarningKind::UnknownHeader(upper.to_owned()),
                });
            }
        }
    }
    Ok(())
}

fn measure_length(text: &str, line: usize) -> Result<Rational, LoadError> {
    let invalid = |reason| LoadError::InvalidValue {
        line,
        what: "measure length",
        reason,
    };
    let v = parse_decimal(text).map_err(|e| invalid(e.reason()))?;
    if v.is_zero() {
        Err(invalid(
            "the measure has no length, so its timing is undefined",
        ))
    } else if v.is_positive() {
        Ok(v)
    } else {
        Err(invalid("not positive"))
    }
}

fn bpm(text: &str, line: usize, what: &'static str) -> Result<Rational, LoadError> {
    let invalid = |reason| LoadError::InvalidValue { line, what, reason };
    let v = parse_decimal(text).map_err(|e| invalid(e.reason()))?;
    if v.is_negative() {
        Err(invalid("negative BPM: reverse scroll is not supported yet"))
    } else if v.is_zero() {
        Err(invalid("not positive"))
    } else if v < Rational::new(BigInt::from(1), BigInt::from(1_000_000)) {
        Err(invalid("below 0.000001"))
    } else {
        Ok(v)
    }
}
