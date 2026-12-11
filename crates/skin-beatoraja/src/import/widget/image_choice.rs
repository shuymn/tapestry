//! Selection follows the source (`SkinImage.java:123-139`): a negative value
//! hides, a value past the table selects entry 0, and a hole hides.

use std::collections::HashMap;

use skin_model::{
    CoverImage, CycleDef, ImageChoiceDef, ImageChoicePart, ImageDef, ImageSpan, PastTable, Program,
    ScreenKind, Source, Track, Ty,
};

use super::super::asset::{ImageKey, NotAdded};
use super::super::policy::{CriticalPart, Role};
use super::super::property::{self, IndexProp, IntProp, Value};
use super::super::report::{NoteKind, PropertyKind, Span, TrackWhy};
use super::super::{Common, Cx, Dst, Prop};
#[cfg(test)]
use super::super::{Event, trace};
use super::{SrcImage, Unplaced};
use crate::error::ImportError;

pub(in super::super) enum SetSelector {
    Expr {
        src: String,
        deviates: bool,
        guard: Option<&'static str>,
    },
    Null,
    Unsupported {
        why: NoteKind,
    },
}

fn value_selector(v: Value) -> String {
    guarded(v.expr(), v.availability())
}

pub(in super::super) fn guarded(src: &str, guard: Option<&str>) -> String {
    match guard {
        Some(valid) => format!("if {valid} then {src} else -1"),
        None => src.to_owned(),
    }
}

fn value_deviates(v: Value) -> bool {
    v.deviates() || v == Value::ExScore
}

pub(in super::super) fn set_selector(kind: ScreenKind, value: &Prop, r: i32) -> SetSelector {
    match property::value_prop(kind, value) {
        IntProp::Shown(v) => SetSelector::Expr {
            src: value_selector(v),
            deviates: value_deviates(v),
            guard: v.availability(),
        },
        IntProp::Unsupported(id) => SetSelector::Unsupported {
            why: NoteKind::UnsupportedProperty {
                kind: PropertyKind::Integer,
                id,
            },
        },
        IntProp::Unavailable(id) => SetSelector::Unsupported {
            why: NoteKind::Unavailable {
                kind: PropertyKind::Integer,
                id,
            },
        },
        IntProp::Null => match property::index_in(kind, r) {
            IndexProp::Null => SetSelector::Null,
            IndexProp::Unsupported(id) => SetSelector::Unsupported {
                why: index_unsupported(id),
            },
            IndexProp::Unavailable(id) => SetSelector::Unsupported {
                why: index_unavailable(id),
            },
            p => SetSelector::Expr {
                src: p.selector().unwrap_or("0").to_owned(),
                deviates: p.deviates(),
                guard: None,
            },
        },
    }
}

pub(in super::super) fn index_unavailable(id: i32) -> NoteKind {
    NoteKind::Unavailable {
        kind: PropertyKind::ImageIndex,
        id,
    }
}

pub(in super::super) fn index_unsupported(id: i32) -> NoteKind {
    NoteKind::UnsupportedProperty {
        kind: PropertyKind::ImageIndex,
        id: Some(id),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Lowered {
    Image,
    Paint,
}

impl Lowered {
    pub(in super::super) fn role(self, failure: bool) -> Role {
        match self {
            Self::Image => Role::Decorative.or_failure(failure),
            Self::Paint => Role::Critical(CriticalPart::Cover),
        }
    }
}

struct Entry {
    image: u32,
    cell: [u32; 2],
    first: u16,
    frames: u16,
    cycle: Option<CycleDef>,
}

fn choice_key(c: &Common, rec: u32, s: &SrcImage) -> ImageKey {
    (
        rec,
        c.filter == skin_model::Filter::Linear,
        s.div,
        true,
        s.timing,
    )
}

fn not_added(e: NotAdded) -> Unplaced {
    let why = match e {
        NotAdded::CellTooLarge { w, h } => NoteKind::CellTooLarge { w, h },
        NotAdded::Image(_) => NoteKind::MissingAsset,
    };
    Unplaced {
        why,
        missing: false,
    }
}

impl Cx<'_> {
    fn selector(&mut self, src: &str, at: Span) -> Result<Program, ImportError> {
        if let Some(p) = self.selectors.get(src) {
            if let Err(l) = self.budget.ops(p) {
                return Err(self.limit(at, l));
            }
            #[cfg(test)]
            trace(Event::Charge);
            return Ok(p.clone());
        }
        let p = self.compile(src, Ty::Int, at)?;
        self.selectors.insert(src.to_owned(), p.clone());
        Ok(p)
    }

    fn place_choice(
        &mut self,
        c: &Common,
        s: &SrcImage,
    ) -> Result<Result<(ImageDef, [u32; 2]), Unplaced>, ImportError> {
        let at = c.span;
        let frames = self.grid_frames(at, s.div)?;
        self.budget.image(frames).map_err(|l| self.limit(at, l))?;
        #[cfg(test)]
        trace(Event::Charge);
        let (file, rect, cell) = match self.src_rect(c.role, at, s, s.div, true)? {
            Ok(found) => found,
            Err(u) => return Ok(Err(u)),
        };
        let def = ImageDef {
            file,
            rect: Some(rect),
            grid: s.div.map(|g| u16::try_from(g).unwrap_or(u16::MAX)),
            cycle: None,
            filter: c.filter,
        };
        Ok(match self.assets.check_image(&def) {
            Ok(()) => Ok((def, cell)),
            Err(e) => Err(not_added(e)),
        })
    }

    fn admit_choice(
        &mut self,
        c: &Common,
        rec: u32,
        s: &SrcImage,
    ) -> Result<Result<(u32, [u32; 2]), Unplaced>, ImportError> {
        let key = choice_key(c, rec, s);
        if let Some(found) = self.assets.image(key, None) {
            return Ok(Ok(found));
        }
        let (def, cell) = match self.place_choice(c, s)? {
            Ok(placed) => placed,
            Err(u) => return Ok(Err(u)),
        };
        Ok(self
            .assets
            .add_image(key, None, def, cell)
            .map_err(not_added))
    }

    #[expect(clippy::too_many_arguments, reason = "the group's parts as read")]
    pub(in super::super) fn image_group(
        &mut self,
        dst: Dst,
        rec: u32,
        s: &SrcImage,
        len: i32,
        selector: (&'static str, bool),
        charged: bool,
        (lowered, role): (Lowered, Role),
    ) -> Result<(), ImportError> {
        let at = dst.span;
        let n = self.grid_frames(at, s.div)?;
        let len = u32::try_from(len).unwrap_or(0);
        let q = n.checked_div(len).unwrap_or(0);
        if q == 0 {
            self.ignored(at, NoteKind::Track(TrackWhy::NeverDrawn));
            return Ok(());
        }
        let refs = usize::try_from(len).unwrap_or(usize::MAX);
        self.budget
            .choice_refs(refs)
            .map_err(|l| self.limit(at, l))?;
        #[cfg(test)]
        trace(Event::Refs);
        let Some(c) = self.turning_image_common(&dst, charged, (lowered, role))? else {
            return Ok(());
        };
        let (src, deviates) = selector;
        let value = self.selector(src, at)?;
        let cycle = match self.src_cycle(&c, q, s)? {
            Ok(cycle) => cycle,
            Err(why) => return self.drop_el(c.role, at, why),
        };
        let (image, cell) = match self.admit_choice(&c, rec, s)? {
            Ok(found) => found,
            Err(u) => return self.drop_el(c.role, at, u.why),
        };
        let frames = u16::try_from(q).map_err(|_| self.range(at, "len"))?;
        #[cfg(test)]
        trace(Event::Table);
        let entries = (0..len)
            .map(|i| {
                let first = u16::try_from(i * q).ok()?;
                Some(Entry {
                    image,
                    cell,
                    first,
                    frames,
                    cycle,
                })
            })
            .collect();
        self.push_choices(c, value, entries, deviates, lowered)
    }

    pub(in super::super) fn image_set_choices(
        &mut self,
        dst: Dst,
        images: Option<u32>,
        src: &str,
        deviates: bool,
        charged: bool,
        (lowered, role): (Lowered, Role),
    ) -> Result<(), ImportError> {
        let at = dst.span;
        let Some(list) = images else {
            self.ignored(at, NoteKind::Track(TrackWhy::NeverDrawn));
            return Ok(());
        };
        if !self.def.arena.is_array(list) {
            return Err(self.def.type_error(list, "images", "an array"));
        }
        let n = self.def.arena.children(list).count();
        if n == 0 {
            self.ignored(at, NoteKind::Track(TrackWhy::NeverDrawn));
            return Ok(());
        }
        self.budget.choice_refs(n).map_err(|l| self.limit(at, l))?;
        #[cfg(test)]
        trace(Event::Refs);
        let Some(c) = self.turning_image_common(&dst, charged, (lowered, role))? else {
            return Ok(());
        };
        let value = self.selector(src, at)?;
        #[cfg(test)]
        trace(Event::Table);
        let items: Vec<u32> = self.def.arena.children(list).collect();
        let mut pending = Vec::with_capacity(items.len());
        let mut placed: HashMap<ImageKey, [u32; 2]> = HashMap::new();
        let mut to_add = Vec::new();
        for item in items {
            let Some(name) = self.def.string(item, "images")? else {
                pending.push(None);
                continue;
            };
            let Some(rec) = self.image_rec(&name)? else {
                self.ignored(self.arena_span(item), NoteKind::UndefinedObject);
                pending.push(None);
                continue;
            };
            let s = self.src_image(rec)?;
            let n = self.grid_frames(at, s.div)?;
            let cycle = match self.src_cycle(&c, n, &s)? {
                Ok(cycle) => cycle,
                Err(why) => return self.drop_el(c.role, at, why),
            };
            let key = choice_key(&c, rec, &s);
            let cell = match (placed.get(&key), self.assets.image(key, None)) {
                (Some(&cell), _) | (None, Some((_, cell))) => cell,
                (None, None) => match self.place_choice(&c, &s)? {
                    Ok((def, cell)) => {
                        placed.insert(key, cell);
                        to_add.push((key, def, cell));
                        cell
                    }
                    Err(Unplaced { why, missing: true }) => {
                        self.ignored(self.arena_span(item), why);
                        pending.push(None);
                        continue;
                    }
                    Err(Unplaced { why, .. }) => return self.drop_el(c.role, at, why),
                },
            };
            let frames = u16::try_from(n).map_err(|_| self.range(at, "images"))?;
            pending.push(Some((key, cell, frames, cycle)));
        }
        if pending.iter().all(Option::is_none) {
            self.ignored(at, NoteKind::Track(TrackWhy::NeverDrawn));
            return Ok(());
        }
        for (_, cell, ..) in pending.iter().flatten() {
            if self.baked_rects(&c, *cell)?.is_none() {
                return self.drop_el(c.role, at, NoteKind::Stretch(c.stretch_mode));
            }
        }
        for (key, def, cell) in to_add {
            if let Err(e) = self.assets.add_image(key, None, def, cell) {
                return self.drop_el(c.role, at, not_added(e).why);
            }
        }
        let entries = pending
            .into_iter()
            .map(|entry| {
                let (key, cell, frames, cycle) = entry?;
                let (image, _) = self.assets.image(key, None)?;
                Some(Entry {
                    image,
                    cell,
                    first: 0,
                    frames,
                    cycle,
                })
            })
            .collect();
        self.push_choices(c, value, entries, deviates, lowered)
    }

    fn push_choices(
        &mut self,
        mut c: Common,
        value: Program,
        entries: Vec<Option<Entry>>,
        deviates: bool,
        lowered: Lowered,
    ) -> Result<(), ImportError> {
        let at = c.span;
        let mut element: Option<Vec<[i32; 4]>> = None;
        let mut choices = Vec::with_capacity(entries.len());
        for entry in entries {
            let Some(e) = entry else {
                choices.push(None);
                continue;
            };
            let Some((rects, native)) = self.baked_rects(&c, e.cell)? else {
                return self.drop_el(c.role, at, NoteKind::Stretch(c.stretch_mode));
            };
            let own: Option<Track> = match &element {
                None => {
                    element = Some(rects);
                    None
                }
                Some(first) if *first == rects => None,
                Some(_) => {
                    self.budget
                        .keys(rects.len())
                        .map_err(|l| self.limit(at, l))?;
                    Some(self.model_track(&c, &rects)?)
                }
            };
            self.cycle_kept(&c, e.cycle.as_ref());
            choices.push(Some(ImageChoicePart {
                span: ImageSpan {
                    image: e.image,
                    first: e.first,
                    frames: e.frames,
                },
                cycle: e.cycle,
                track: own,
                native,
            }));
        }
        let Some(rects) = element else {
            self.ignored(at, NoteKind::Track(TrackWhy::NeverDrawn));
            return Ok(());
        };
        let t = self.model_track(&c, &rects)?;
        c.display_deviation |= deviates;
        let index = u32::try_from(self.widgets.image_choices.len()).unwrap_or(u32::MAX);
        self.widgets.image_choices.push(ImageChoiceDef {
            value,
            choices,
            past_table: PastTable::First,
        });
        match lowered {
            Lowered::Image => self.push(c, Source::ImageChoice(index), t),
            Lowered::Paint => self.push_paint(c, CoverImage::Choice(index), None, t, None),
        }
    }
}
