use std::cell::{Cell, RefCell};
use std::ops::Range;

use super::Cx;
use super::report::{self, NoteKind, Severity};

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static LAST: RefCell<Vec<DestinationEntry>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn recording<T>(f: impl FnOnce() -> T) -> (T, Vec<DestinationEntry>) {
    ARMED.with(|a| a.set(true));
    LAST.with(|l| l.borrow_mut().clear());
    let out = f();
    ARMED.with(|a| a.set(false));
    (out, LAST.with(RefCell::take))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Became {
    Retained,
    Folded,
    Dropped,
    Ignored,
    NoElement,
    Refused,
    NotReached,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DestinationNote {
    pub at: Option<(String, u32, u32)>,
    pub severity: Severity,
    pub kind: NoteKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DestinationEntry {
    pub index: usize,
    pub id: Option<String>,
    pub kind: Option<String>,
    pub became: Became,
    pub elements: Range<usize>,
    pub notes: Vec<DestinationNote>,
    pub suppressed: u32,
}

fn not_reached(index: usize, element: usize) -> DestinationEntry {
    DestinationEntry {
        index,
        id: None,
        kind: None,
        became: Became::NotReached,
        elements: element..element,
        notes: Vec::new(),
        suppressed: 0,
    }
}

struct Read {
    id: Option<String>,
    kind: Option<String>,
    refused: bool,
    folded: bool,
    dropped: bool,
    ignored: bool,
    elements: Range<usize>,
    notes: Range<usize>,
    suppressed: u32,
}

pub(super) struct Recorder {
    armed: bool,
    total: usize,
    read: Vec<Read>,
    elements_at: usize,
    notes_at: usize,
    suppressed_at: u32,
    dropped_at: u32,
    ignored_at: u32,
}

impl Recorder {
    pub(super) fn new(total: usize) -> Self {
        let armed = ARMED.with(Cell::get);
        if armed {
            let rows = (0..total).map(|index| not_reached(index, 0)).collect();
            LAST.with(|l| *l.borrow_mut() = rows);
        }
        Self {
            armed,
            total,
            read: Vec::new(),
            elements_at: 0,
            notes_at: 0,
            suppressed_at: 0,
            dropped_at: 0,
            ignored_at: 0,
        }
    }

    pub(super) fn begin(&mut self, cx: &mut Cx<'_>) {
        if self.armed {
            self.elements_at = cx.elements.len();
            self.notes_at = cx.notes.list.len();
            self.suppressed_at = cx.notes.suppressed;
            self.dropped_at = cx.notes.dropped;
            self.ignored_at = cx.notes.ignored;
            cx.folded = false;
        }
    }

    pub(super) fn end(&mut self, cx: &mut Cx<'_>, index: usize, refused: bool) {
        if !self.armed {
            return;
        }
        let e = cx.element.as_ref().filter(|e| e.index == index);
        self.read.push(Read {
            id: e.and_then(|e| e.id.clone()),
            kind: e.and_then(|e| e.kind.clone()),
            refused,
            folded: cx.folded,
            dropped: cx.notes.dropped > self.dropped_at,
            ignored: cx.notes.ignored > self.ignored_at,
            elements: self.elements_at..cx.elements.len(),
            notes: self.notes_at..cx.notes.list.len(),
            suppressed: cx.notes.suppressed.saturating_sub(self.suppressed_at),
        });
        if refused {
            self.publish(cx);
        }
    }

    pub(super) fn publish(&mut self, cx: &mut Cx<'_>) {
        if !self.armed {
            return;
        }
        let located = report::locate(&cx.def.arena, &cx.notes.list);
        let sources = cx.def.arena.sources();
        let mut entries: Vec<DestinationEntry> = self
            .read
            .drain(..)
            .zip(0..)
            .map(|(r, index)| {
                let notes: Vec<DestinationNote> = located
                    .get(r.notes)
                    .unwrap_or_default()
                    .iter()
                    .map(|n| DestinationNote {
                        at: n.at.map(|at| {
                            let file = sources
                                .get(usize::from(at.source))
                                .cloned()
                                .unwrap_or_default();
                            (file, at.line, at.col)
                        }),
                        severity: n.severity,
                        kind: n.kind,
                    })
                    .collect();
                let became = if r.refused {
                    Became::Refused
                } else if !r.elements.is_empty() {
                    Became::Retained
                } else if r.folded {
                    Became::Folded
                } else if r.dropped {
                    Became::Dropped
                } else if r.ignored {
                    Became::Ignored
                } else {
                    Became::NoElement
                };
                DestinationEntry {
                    index,
                    id: r.id,
                    kind: r.kind,
                    became,
                    elements: r.elements,
                    notes,
                    suppressed: r.suppressed,
                }
            })
            .collect();
        let end = cx.elements.len();
        for index in entries.len()..self.total {
            entries.push(not_reached(index, end));
        }
        LAST.with(|l| *l.borrow_mut() = entries);
        cx.located = Some(located);
        self.armed = false;
    }
}
