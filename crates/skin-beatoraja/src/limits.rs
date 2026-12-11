pub const MAX_FILE_BYTES: u64 = 16 << 20;
pub const MAX_INPUT_BYTES: u64 = 32 << 20;
pub const MAX_DEPTH: u32 = 64;
pub const MAX_NODES: usize = 2 << 20;
pub const MAX_EXPANDED: usize = 2 << 20;
pub const MAX_STRING_BYTES: usize = 64 << 10;
pub const MAX_DECODED_BYTES: u64 = 32 << 20;
pub const MAX_INCLUDE_DEPTH: u32 = 16;
pub const MAX_INCLUDE_PARSES: u32 = 1_024;
pub const MAX_LIST_ENTRIES: usize = 4_096;
pub const MAX_OPTIONS: usize = 1_024;
pub const MAX_OPTION_ITEMS: usize = 16_384;
pub const MAX_FILE_CHOICES: usize = 1_024;
pub const MAX_OFFSETS: usize = 1_024;

pub const MAX_RESOLVED_DIGIT_OFFSETS: usize = 65_536;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub(crate) expanded: usize,
    pub(crate) decoded_bytes: u64,
}

impl Limits {
    pub(crate) const STANDARD: Self = Self {
        expanded: MAX_EXPANDED,
        decoded_bytes: MAX_DECODED_BYTES,
    };
}

pub const MAX_NOTES: usize = 4_096;

pub const MAX_NOTE_FALLBACKS: usize = crate::import::NOTE_PARTS;
