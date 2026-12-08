#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering, fence};

use bms_model::TimeUs;

pub const READ_TRIES: u32 = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SectionValue {
    pub revision: u64,
    pub last: Option<TimeUs>,
    pub held: bool,
    pub overflow: bool,
    pub unfocused: bool,
    pub focus_losses: u64,
}

const HELD: u64 = 1;
const OVERFLOW: u64 = 2;
const UNFOCUSED: u64 = 4;

#[derive(Debug)]
pub struct Section {
    seq: AtomicU64,
    revision: AtomicU64,
    last: AtomicI64,
    flags: AtomicU64,
    focus_losses: AtomicU64,
}

impl Default for Section {
    fn default() -> Self {
        Self {
            seq: AtomicU64::new(0),
            revision: AtomicU64::new(0),
            last: AtomicI64::new(i64::MIN),
            flags: AtomicU64::new(0),
            focus_losses: AtomicU64::new(0),
        }
    }
}

#[derive(Debug)]
pub struct Writing<'a>(&'a Section);

impl Writing<'_> {
    pub fn commit(self, value: SectionValue) {
        let s = self.0;
        s.revision.store(value.revision, Ordering::Relaxed);
        s.last
            .store(value.last.map_or(i64::MIN, |t| t.0), Ordering::Relaxed);
        let flags = (if value.held { HELD } else { 0 })
            | (if value.overflow { OVERFLOW } else { 0 })
            | (if value.unfocused { UNFOCUSED } else { 0 });
        s.flags.store(flags, Ordering::Relaxed);
        s.focus_losses.store(value.focus_losses, Ordering::Relaxed);
    }
}

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        self.0.seq.fetch_add(1, Ordering::Release);
    }
}

impl Section {
    pub fn begin(&self) -> Writing<'_> {
        self.seq.fetch_add(1, Ordering::Relaxed);
        fence(Ordering::Release);
        Writing(self)
    }

    pub fn publish(&self, value: SectionValue) {
        self.begin().commit(value);
    }

    pub fn focus_losses(&self) -> u64 {
        self.focus_losses.load(Ordering::Acquire)
    }

    fn fields(&self) -> SectionValue {
        let last = self.last.load(Ordering::Relaxed);
        let flags = self.flags.load(Ordering::Relaxed);
        SectionValue {
            revision: self.revision.load(Ordering::Relaxed),
            last: (last != i64::MIN).then_some(TimeUs(last)),
            held: flags & HELD != 0,
            overflow: flags & OVERFLOW != 0,
            unfocused: flags & UNFOCUSED != 0,
            focus_losses: self.focus_losses.load(Ordering::Relaxed),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActivityRead {
    pub window: SectionValue,
    pub input: SectionValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ingress(u64);

impl Ingress {
    pub const INITIAL: Self = Self(1);

    #[must_use]
    pub const fn is_open(self) -> bool {
        self.0 & 1 != 0
    }

    #[must_use]
    pub const fn next(self, open: bool) -> Self {
        Self((self.0 & !1).wrapping_add(2) | open as u64)
    }

    #[must_use]
    pub fn admits(self, stamp: Self) -> bool {
        self == stamp && self.is_open()
    }
}

#[derive(Debug)]
pub struct ActivityRecord {
    pub window: Section,
    pub input: Section,
    opened: AtomicU32,
    ingress: AtomicU64,
}

impl Default for ActivityRecord {
    fn default() -> Self {
        Self {
            window: Section::default(),
            input: Section::default(),
            opened: AtomicU32::new(0),
            ingress: AtomicU64::new(Ingress::INITIAL.0),
        }
    }
}

impl ActivityRecord {
    pub fn read(&self) -> Option<ActivityRead> {
        self.read_racing(|| {})
    }

    fn read_racing(&self, mut between: impl FnMut()) -> Option<ActivityRead> {
        for _ in 0..READ_TRIES {
            let w = self.window.seq.load(Ordering::Acquire);
            let i = self.input.seq.load(Ordering::Acquire);
            if w.is_multiple_of(2) && i.is_multiple_of(2) {
                let read = ActivityRead {
                    window: self.window.fields(),
                    input: self.input.fields(),
                };
                between();
                fence(Ordering::Acquire);
                if self.window.seq.load(Ordering::Relaxed) == w
                    && self.input.seq.load(Ordering::Relaxed) == i
                {
                    return Some(read);
                }
            }
            std::hint::spin_loop();
        }
        None
    }

    pub fn opened(&self) -> u32 {
        self.opened.load(Ordering::Acquire)
    }

    pub fn set_opened(&self, generation: u32) {
        self.opened.store(generation, Ordering::Release);
    }

    pub fn ingress(&self) -> Ingress {
        Ingress(self.ingress.load(Ordering::Acquire))
    }

    pub fn set_ingress(&self, word: Ingress) {
        self.ingress.store(word.0, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use bms_model::TimeUs;

    use super::{ActivityRecord, READ_TRIES, SectionValue};

    #[test]
    fn a_torn_read_is_rejected() {
        let record = ActivityRecord::default();
        let value = SectionValue {
            revision: 3,
            last: Some(TimeUs(7)),
            held: true,
            ..SectionValue::default()
        };
        let writing = record.input.begin();
        assert_eq!(record.read(), None, "the input side's write in progress");
        writing.commit(value);
        let read = record.read().unwrap();
        assert_eq!(read.input, value);
        let writing = record.window.begin();
        assert_eq!(record.read(), None, "the window side's write in progress");
        drop(writing);
        assert_eq!(record.read().unwrap().input, value, "dropped: unchanged");
        record.window.publish(SectionValue {
            unfocused: true,
            focus_losses: 1,
            ..SectionValue::default()
        });
        let read = record.read().unwrap();
        assert!(read.window.unfocused);
        assert_eq!(record.window.focus_losses(), 1);
    }

    #[test]
    fn a_write_completed_during_a_read_is_rejected() {
        for section in ["input", "window"] {
            let record = ActivityRecord::default();
            let written = |n: u64| SectionValue {
                revision: n,
                last: Some(TimeUs(i64::try_from(n).unwrap())),
                held: true,
                ..SectionValue::default()
            };
            let publish = |n| match section {
                "input" => record.input.publish(written(n)),
                _ => record.window.publish(written(n)),
            };
            let mut n = 0;
            let read = record.read_racing(|| {
                n += 1;
                publish(n);
            });
            assert_eq!(read, None, "{section}: written in every attempt");
            assert_eq!(n, u64::from(READ_TRIES), "{section}");
            let mut once = false;
            let read = record
                .read_racing(|| {
                    if !once {
                        once = true;
                        publish(100);
                    }
                })
                .unwrap();
            let got = match section {
                "input" => read.input,
                _ => read.window,
            };
            assert_eq!(got, written(100), "{section}: read whole after it");
        }
    }
}
