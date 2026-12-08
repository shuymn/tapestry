#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Versions,
    Chart,
    Preset,
    Session,
    Devices,
    Start,
    Tuning,
    Events,
    Arrivals,
    Status,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("the file is {len} bytes, above the limit of {max}")]
    FileTooLarge { len: usize, max: usize },
    #[error("not an input log")]
    BadMagic,
    #[error("unsupported format version {0}")]
    UnsupportedVersion(u16),
    #[error("unsupported body encoding {0}")]
    UnsupportedEncoding(u8),
    #[error("the declared body length {declared} is above the limit of {max}")]
    DeclaredLengthTooLarge { declared: u32, max: u32 },
    #[error("the body does not decompress within its declared length")]
    Decompress,
    #[error("the body decompresses to {actual} bytes, not the declared {declared}")]
    LengthMismatch { declared: u32, actual: usize },
    #[error("the data ends in the middle of a value")]
    Truncated,
    #[error("section {section:?} declares {len} bytes but {remaining} remain")]
    SectionLength {
        section: Section,
        len: u32,
        remaining: usize,
    },
    #[error("unexpected bytes after the last value")]
    TrailingBytes,
    #[error("a varint is overlong or out of range")]
    BadVarint,
    #[error("invalid {0}")]
    InvalidValue(&'static str),
    #[error("a string is not UTF-8")]
    InvalidUtf8,
    #[error("the record has no source")]
    NoSources,
    #[error("{0} sources exceed the limit")]
    TooManySources(u64),
    #[error("{0} events exceed the limit")]
    TooManyEvents(u64),
    #[error("the record binds too many controls")]
    TooManyBindings,
    #[error("the held-input snapshot names too many controls")]
    TooManyHeld,
    #[error("a list of {0} elements exceeds the data")]
    CountBeyondData(u64),
    #[error("unknown source {0}")]
    UnknownSource(u16),
    #[error("the preset hash does not match its bytes")]
    PresetHashMismatch,
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::{DecodeError, Section};

    #[test]
    fn decode_errors_are_leaves_with_their_messages() {
        let cases = [
            (
                DecodeError::FileTooLarge { len: 9, max: 8 },
                "the file is 9 bytes, above the limit of 8",
            ),
            (DecodeError::BadMagic, "not an input log"),
            (
                DecodeError::UnsupportedVersion(3),
                "unsupported format version 3",
            ),
            (
                DecodeError::UnsupportedEncoding(4),
                "unsupported body encoding 4",
            ),
            (
                DecodeError::DeclaredLengthTooLarge {
                    declared: 9,
                    max: 8,
                },
                "the declared body length 9 is above the limit of 8",
            ),
            (
                DecodeError::Decompress,
                "the body does not decompress within its declared length",
            ),
            (
                DecodeError::LengthMismatch {
                    declared: 9,
                    actual: 8,
                },
                "the body decompresses to 8 bytes, not the declared 9",
            ),
            (
                DecodeError::Truncated,
                "the data ends in the middle of a value",
            ),
            (
                DecodeError::SectionLength {
                    section: Section::Events,
                    len: 9,
                    remaining: 8,
                },
                "section Events declares 9 bytes but 8 remain",
            ),
            (
                DecodeError::TrailingBytes,
                "unexpected bytes after the last value",
            ),
            (
                DecodeError::BadVarint,
                "a varint is overlong or out of range",
            ),
            (DecodeError::InvalidValue("tag"), "invalid tag"),
            (DecodeError::InvalidUtf8, "a string is not UTF-8"),
            (DecodeError::NoSources, "the record has no source"),
            (DecodeError::TooManySources(5), "5 sources exceed the limit"),
            (DecodeError::TooManyEvents(6), "6 events exceed the limit"),
            (
                DecodeError::TooManyBindings,
                "the record binds too many controls",
            ),
            (
                DecodeError::TooManyHeld,
                "the held-input snapshot names too many controls",
            ),
            (
                DecodeError::CountBeyondData(7),
                "a list of 7 elements exceeds the data",
            ),
            (DecodeError::UnknownSource(2), "unknown source 2"),
            (
                DecodeError::PresetHashMismatch,
                "the preset hash does not match its bytes",
            ),
        ];
        for (e, message) in cases {
            assert_eq!(e.to_string(), message);
            assert!(e.source().is_none(), "{e:?} has a source");
        }
    }
}
