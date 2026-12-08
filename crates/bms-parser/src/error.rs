use bms_model::{ModelError, PresentationError};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LoadError {
    #[error("file of {bytes} bytes is too large")]
    FileTooLarge { bytes: usize },
    #[error("line {line}: too many lines")]
    TooManyLines { line: usize },
    #[error("line {line}: too many objects")]
    TooManyObjects { line: usize },
    #[error("line {line}: measure {measure} is out of range")]
    MeasureOutOfRange { line: usize, measure: u32 },
    #[error("line {line}: {what}: {reason}")]
    InvalidValue {
        line: usize,
        what: &'static str,
        reason: &'static str,
    },
    #[error("line {line}: unsupported {what}")]
    Unsupported { line: usize, what: String },
    #[error("measure {measure}: chart is longer than the duration limit")]
    DurationExceeded { measure: u16 },
    #[error("measure {measure}: exact time is larger than the size limit")]
    TimeOverflow { measure: u16 },
    #[error("measure {measure}: display position is out of range")]
    PositionOverflow { measure: u16 },
    #[error("measure {measure}: chart is too long to play at this speed")]
    TooLongAtSpeed { measure: u16 },
    #[error("line {line}: sound path must stay relative to the chart folder")]
    SoundPathRejected { line: usize },
    #[error("line {line}: sound file resolves outside the chart folder")]
    SoundPathEscapes { line: usize },
    #[error("chart folder: {kind}")]
    ChartDir { kind: std::io::ErrorKind },
    #[error("measure {measure}: too many timeline rows")]
    TimelineLimit { measure: u16 },
    #[error("resolved chart is invalid")]
    Model(#[source] ModelError),
    #[error("resolved chart's timeline links are invalid")]
    Links(#[source] Box<PresentationError>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    pub line: Option<usize>,
    pub kind: WarningKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WarningKind {
    DecodeErrors,
    UnknownHeader(String),
    IgnoredChannel(String),
    InvalidObject,
    OddObjectData,
    IgnoredValue(&'static str),
    NotANumber(&'static str),
    MissingBpm,
    PlayerNotOne,
    UndefinedReference,
    ZeroStop,
    MissingSoundFile,
    UnpairedLongNoteStart,
    UnpairedLongNoteEnd,
    SamePositionNoteDropped,
    NoteInsideLongNoteDropped,
    NoPlayableNotes,
    UnmatchedDirective(&'static str),
    UnclosedIf,
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use bms_model::ModelError;

    use super::LoadError;

    #[test]
    fn model_error_is_the_source() {
        let e = LoadError::Model(ModelError::Overflow);
        assert_eq!(e.to_string(), "resolved chart is invalid");
        let source = e.source().expect("the model error is the source");
        assert_eq!(
            source.downcast_ref::<ModelError>(),
            Some(&ModelError::Overflow)
        );
        assert!(
            source.source().is_none(),
            "the chain ends at the model error"
        );
        assert!(
            !e.to_string().contains(&source.to_string()),
            "the message leaves the cause to the chain"
        );
    }

    #[test]
    fn leaf_errors_have_no_source() {
        let e = LoadError::ChartDir {
            kind: std::io::ErrorKind::NotFound,
        };
        assert_eq!(e.to_string(), "chart folder: entity not found");
        assert!(e.source().is_none());
        let e = LoadError::Unsupported {
            line: 3,
            what: "#LNTYPE 2".to_owned(),
        };
        assert_eq!(e.to_string(), "line 3: unsupported #LNTYPE 2");
        assert!(e.source().is_none());
    }
}
