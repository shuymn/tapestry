use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScreenKind {
    Play,
    Selection,
    Decision,
    Result,
}

impl fmt::Display for ScreenKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Play => "7-key play",
            Self::Selection => "song selection",
            Self::Decision => "song decision",
            Self::Result => "single-chart result",
        })
    }
}
