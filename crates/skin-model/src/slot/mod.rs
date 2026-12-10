use crate::{Field, TimerDef};

const fn same(a: &str, b: &str) -> bool {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    loop {
        match (a.split_first(), b.split_first()) {
            (None, None) => return true,
            (Some((x, ra)), Some((y, rb))) if *x == *y => (a, b) = (ra, rb),
            _ => return false,
        }
    }
}

const fn starts_with(s: &str, prefix: &str) -> bool {
    let (mut s, mut p) = (s.as_bytes(), prefix.as_bytes());
    loop {
        match (s.split_first(), p.split_first()) {
            (_, None) => return true,
            (Some((x, rs)), Some((y, rp))) if *x == *y => (s, p) = (rs, rp),
            _ => return false,
        }
    }
}

macro_rules! table_fns {
    ($entry:ty, $slot:ident, $run:ident, $unknown:literal, $no_run:literal, $split:literal) => {
        #[must_use]
        #[track_caller]
        pub(crate) const fn $slot(table: &[$entry], name: &str) -> u16 {
            let (mut rest, mut slot) = (table, 0_u16);
            while let Some((e, tail)) = rest.split_first() {
                if same(e.name, name) {
                    return slot;
                }
                (rest, slot) = (tail, slot + 1);
            }
            panic!($unknown)
        }

        #[must_use]
        #[track_caller]
        pub(crate) const fn $run(table: &[$entry], prefix: &str) -> Run {
            let (mut rest, mut slot) = (table, 0_u16);
            let mut found: Option<Run> = None;
            while let Some((e, tail)) = rest.split_first() {
                if starts_with(e.name, prefix) {
                    found = match found {
                        None => Some(Run {
                            start: slot,
                            len: 1,
                        }),
                        Some(r) if r.start + r.len == slot => Some(Run {
                            start: r.start,
                            len: r.len + 1,
                        }),
                        Some(_) => panic!($split),
                    };
                }
                (rest, slot) = (tail, slot + 1);
            }
            match found {
                Some(r) => r,
                None => panic!($no_run),
            }
        }
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) start: u16,
    pub(crate) len: u16,
}

table_fns!(
    Field,
    field,
    field_run,
    "no field of that name in the table",
    "no field with that prefix in the table",
    "the fields with that prefix are not contiguous"
);
table_fns!(
    TimerDef,
    timer,
    timer_run,
    "no timer of that name in the table",
    "no timer with that prefix in the table",
    "the timers with that prefix are not contiguous"
);

#[must_use]
pub(crate) const fn timer_count(table: &[TimerDef]) -> u16 {
    let (mut rest, mut n) = (table, 0_u16);
    while let Some((_, tail)) = rest.split_first() {
        (rest, n) = (tail, n + 1);
    }
    n
}

macro_rules! slots {
    ($find:ident($table:expr); $($(#[$meta:meta])* $name:ident = $entry:literal),* $(,)?) => {
        $(
            $(#[$meta])*
            pub const $name: u16 = $crate::slot::$find($table, $entry);
        )*
    };
}

pub(crate) use slots;
