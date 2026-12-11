#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    pub dest: usize,
    pub field: &'static str,
    pub index: u32,
    pub callable: u32,
    pub path: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Raw {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Other(&'static str),
    Text(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Value(Raw),
    Error,
    Unavailable,
    Unanswered(&'static str),
    Budget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Selector,
    Sentinel,
    Condition,
    /// The object's timer was off, or its keyframes did not reach the
    /// frame's time (`SkinObject.java:348-375`).
    Hidden,
    Unavailable,
    Inconclusive,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Point {
    Ran { key: Key, outcome: Outcome },
    NotReached { key: Key, why: Cause },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerOut {
    pub key: Key,
    pub on: bool,
    pub start: Option<i64>,
    /// Whether the object's selected source is available, so it draws
    /// once its region does (`SkinImage.java:133-139`); `None` when the
    /// facts leave that entry unknown.
    pub shown: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct RefFrame {
    pub points: Vec<Point>,
    pub timers: Vec<TimerOut>,
    pub objects: Vec<std::ops::Range<usize>>,
    pub outside: bool,
}

#[derive(Clone, Debug)]
pub struct Listed {
    pub dest: usize,
    pub what: String,
    pub callables: Vec<Key>,
}

#[derive(Clone, Debug, Default)]
pub struct Observed {
    pub frames: Vec<RefFrame>,
    pub unmodelled: Vec<Listed>,
    pub removed: Vec<Listed>,
    pub unresolved: Vec<Listed>,
    pub sites: std::collections::BTreeMap<u32, (String, u32)>,
    pub ends: std::collections::BTreeMap<u32, u32>,
    pub observers: std::collections::BTreeSet<u32>,
    pub custom: usize,
    pub root: std::path::PathBuf,
    pub installed: Vec<Vec<Key>>,
    pub texts: std::collections::BTreeSet<Key>,
    pub sliders: std::collections::BTreeSet<Key>,
}

pub fn intern(s: &str) -> &'static str {
    use std::collections::BTreeSet;
    thread_local! {
        static SEEN: std::cell::RefCell<BTreeSet<&'static str>> =
            const { std::cell::RefCell::new(BTreeSet::new()) };
    }
    SEEN.with(|seen| {
        let mut seen = seen.borrow_mut();
        if let Some(&p) = seen.get(s) {
            return p;
        }
        let p: &'static str = Box::leak(s.to_owned().into_boxed_str());
        seen.insert(p);
        p
    })
}
