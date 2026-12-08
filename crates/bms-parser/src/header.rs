use crate::parse::{objects, split_channel, split_header};
use crate::{Limits, LoadError};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ChartMode {
    SevenKey,
    #[default]
    FiveKey,
    TwoPlayer,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub header: Header,
    pub mode: ChartMode,
    pub random: bool,
    pub bga: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub artist: Option<String>,
    pub subartist: Option<String>,
    pub genre: Option<String>,
    pub playlevel: Option<String>,
    pub difficulty: Option<String>,
    pub bpm: Option<String>,
}

pub fn read_header(bytes: &[u8], limits: &Limits) -> Result<Header, LoadError> {
    read_listing(bytes, limits).map(|listing| listing.header)
}

pub fn read_listing(bytes: &[u8], limits: &Limits) -> Result<Listing, LoadError> {
    if bytes.len() > limits.max_file_bytes {
        return Err(LoadError::FileTooLarge { bytes: bytes.len() });
    }
    Ok(listing(&crate::decode(bytes, &mut Vec::new())))
}

const fn two_player(channel: [u8; 2]) -> bool {
    matches!(channel, [b'2' | b'4' | b'6' | b'E', b'1'..=b'9'])
}

const fn key_6_or_7(channel: [u8; 2]) -> bool {
    matches!(channel, [b'1' | b'3' | b'5' | b'D', b'8' | b'9'])
}

pub(crate) fn listing(text: &str) -> Listing {
    let mut header = Header::default();
    let (mut two, mut seven, mut random, mut bga) = (false, false, false, false);
    let mut depth = 0_usize;
    for raw_line in text.lines() {
        let Some(body) = raw_line.trim().strip_prefix('#') else {
            continue;
        };
        if let Some((_, channel, data)) = split_channel(body) {
            if !two
                && (two_player(channel) || (!seven && key_6_or_7(channel)))
                && objects(channel, data.trim()).any(|(_, id)| id.is_some())
            {
                two |= two_player(channel);
                seven |= key_6_or_7(channel);
            }
            continue;
        }
        let (name, value) = split_header(body);
        let upper = name.to_ascii_uppercase();
        random |= matches!(upper.as_str(), "RANDOM" | "SETRANDOM");
        let field = match upper.as_str() {
            "IF" | "SWITCH" | "SETSWITCH" => {
                depth = depth.saturating_add(1);
                continue;
            }
            "ENDIF" | "ENDSW" => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ if depth > 0 => continue,
            _ if crate::parse::defines_bga(&upper, value) => {
                bga = true;
                continue;
            }
            "TITLE" => &mut header.title,
            "SUBTITLE" => &mut header.subtitle,
            "ARTIST" => &mut header.artist,
            "SUBARTIST" => &mut header.subartist,
            "GENRE" => &mut header.genre,
            "PLAYLEVEL" => &mut header.playlevel,
            "DIFFICULTY" if crate::parse::sets_difficulty(value) => &mut header.difficulty,
            "BPM" => &mut header.bpm,
            _ => continue,
        };
        *field = Some(value.to_owned());
    }
    let mode = if two {
        ChartMode::TwoPlayer
    } else if seven {
        ChartMode::SevenKey
    } else {
        ChartMode::FiveKey
    };
    Listing {
        header,
        mode,
        random,
        bga,
    }
}
