use bms_model::ChartSummary;
use bms_parser::Header;

// Source: SF-021
const KEYWORDS: [(&str, u8); 6] = [
    ("beginner", 1),
    ("normal", 2),
    ("hyper", 3),
    ("another", 4),
    ("insane", 5),
    ("leggendaria", 5),
];

// Source: SF-021
const NOTE_COUNTS: [(u64, u8); 4] = [(250, 1), (600, 2), (1_000, 3), (2_000, 4)];

#[must_use]
pub fn of(header: &Header, summary: Option<&ChartSummary>) -> u8 {
    let declared = header
        .difficulty
        .as_deref()
        .and_then(bms_parser::header_integer)
        .unwrap_or(0);
    if declared != 0 {
        return u8::try_from(declared)
            .ok()
            .filter(|d| (1..=5).contains(d))
            .unwrap_or(0);
    }
    keyword(header.subtitle.as_deref())
        .or_else(|| keyword(header.title.as_deref()))
        .or_else(|| summary.map(by_notes))
        .unwrap_or(0)
}

// Source: SF-021
fn keyword(text: Option<&str>) -> Option<u8> {
    let text = text?.to_lowercase();
    KEYWORDS
        .iter()
        .find(|(word, _)| text.contains(word))
        .map(|&(_, difficulty)| difficulty)
}

// Source: SF-021
fn by_notes(summary: &ChartSummary) -> u8 {
    let notes = u64::from(summary.taps) + u64::from(summary.longs);
    NOTE_COUNTS
        .iter()
        .find(|&&(below, _)| notes < below)
        .map_or(5, |&(_, difficulty)| difficulty)
}
