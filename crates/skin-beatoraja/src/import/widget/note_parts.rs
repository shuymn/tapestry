use super::super::Cx;
use super::super::geom::Q;
use super::super::policy::CriticalPart;
use super::super::report::{NoteKind, PartWhy, Span};
use crate::error::ImportError;
use crate::tree::Scalar;

pub(super) const LANES: usize = 8;

/// The part arrays, in the record's field order.
const FIELDS: [&str; 18] = [
    "note",
    "lnstart",
    "lnend",
    "lnbody",
    "lnbodyActive",
    "lnactive",
    "hcnstart",
    "hcnend",
    "hcnbody",
    "hcnactive",
    "hcnbodyActive",
    "hcndamage",
    "hcnbodyMiss",
    "hcnreactive",
    "hcnbodyReactive",
    "mine",
    "hidden",
    "processed",
];

const NOTE: usize = 0;
const LNSTART: usize = 1;
const LNEND: usize = 2;
const LNBODY: usize = 3;
const LNBODY_ACTIVE: usize = 4;
const LNACTIVE: usize = 5;
const HCNSTART: usize = 6;
const HCNEND: usize = 7;
const HCNBODY: usize = 8;
const HCNACTIVE: usize = 9;
const HCNBODY_ACTIVE: usize = 10;
const HCNDAMAGE: usize = 11;
const HCNBODY_MISS: usize = 12;
const HCNREACTIVE: usize = 13;
const HCNBODY_REACTIVE: usize = 14;
const MINE: usize = 15;
const HIDDEN: usize = 16;
const PROCESSED: usize = 17;

#[derive(Clone, Copy, Default)]
struct Scan {
    node: Option<u32>,
    len: u32,
    first: [u32; LANES],
}

pub(super) const PARTS: usize = 12;

pub(super) const HCN_FALLBACK: [usize; 6] = [1, 2, 3, 4, 3, 4];

pub(super) struct NotePartsPlan {
    pub(super) nodes: [[u32; PARTS]; LANES],
    pub(super) fields: [&'static str; PARTS],
    pub(super) given: [bool; PARTS],
    pub(super) hidden: bool,
    pub(super) processed: [Option<u32>; LANES],
}

impl Cx<'_> {
    pub(super) fn part_error(
        &self,
        at: Span,
        node: Option<u32>,
        field: &'static str,
        why: PartWhy,
    ) -> ImportError {
        let at = node.map_or(at, |n| self.arena_span(n));
        ImportError::Critical {
            at: self.loc(at),
            part: CriticalPart::Lanes,
            why: NoteKind::NotePart { field, why },
        }
    }

    fn scan_part(
        &self,
        at: Span,
        i: usize,
        node: Option<u32>,
        drawn: bool,
    ) -> Result<Scan, ImportError> {
        let field = FIELDS.get(i).copied().unwrap_or("note");
        let lenient = i == HIDDEN || i == PROCESSED;
        let Some(f) = node else {
            return Ok(Scan::default());
        };
        let arena = &self.def.arena;
        if arena.is_mixed(f) {
            return Err(self.def.mixed_error(f));
        }
        if !arena.is_array(f) {
            if lenient {
                return Err(self.def.type_error(f, field, "an array"));
            }
            if !drawn {
                return Ok(Scan::default());
            }
            let why = if matches!(arena.scalar(f), Scalar::Null) {
                PartWhy::Null
            } else {
                PartWhy::NotArray
            };
            return Err(self.part_error(at, Some(f), field, why));
        }
        let mut scan = Scan {
            node: Some(f),
            ..Scan::default()
        };
        let lanes = u32::try_from(LANES).unwrap_or(u32::MAX);
        for (index, c) in (0_u32..).zip(arena.children(f)) {
            let why = match arena.scalar(c) {
                Scalar::Object | Scalar::Array if lenient => {
                    return Err(self.def.type_error(c, field, "a string"));
                }
                _ if !drawn || index >= lanes => None,
                Scalar::Object | Scalar::Array => Some(PartWhy::BadEntry { index }),
                Scalar::Null => Some(PartWhy::NullEntry { index }),
                _ => None,
            };
            if let Some(why) = why {
                return Err(self.part_error(at, Some(c), field, why));
            }
            if let Some(slot) = usize::try_from(index)
                .ok()
                .and_then(|i| scan.first.get_mut(i))
            {
                *slot = c;
            }
            scan.len = index.saturating_add(1);
        }
        Ok(scan)
    }

    pub(super) fn note_parts(&self, rec: u32) -> Result<NotePartsPlan, ImportError> {
        let at = self.arena_span(rec);
        let nodes = self.def.fields(rec, FIELDS);
        let node = |i: usize| nodes.get(i).copied().flatten();
        let field = |i: usize| FIELDS.get(i).copied().unwrap_or("note");

        let ln_active = self
            .scan_part(at, LNBODY_ACTIVE, node(LNBODY_ACTIVE), false)?
            .len
            > 0;
        let (on, off) = if ln_active {
            (LNBODY_ACTIVE, LNBODY)
        } else {
            (LNBODY, LNACTIVE)
        };
        let hcn_new = self
            .scan_part(at, HCNBODY_ACTIVE, node(HCNBODY_ACTIVE), false)?
            .len
            > 0;
        // Source: SF-032
        let [held, inactive, reactive, damage] = if hcn_new {
            [HCNBODY_ACTIVE, HCNBODY, HCNBODY_REACTIVE, HCNBODY_MISS]
        } else {
            [HCNBODY, HCNACTIVE, HCNDAMAGE, HCNREACTIVE]
        };
        let ln = [NOTE, LNSTART, LNEND, on, off, MINE];
        let hcn = [HCNSTART, HCNEND, held, inactive, reactive, damage];
        let given = |i: usize| {
            node(i).is_some_and(|n| {
                let arena = &self.def.arena;
                arena.is_array(n) && arena.children(n).next().is_some()
            })
        };
        let drawn = |i: usize| ln.contains(&i) || (hcn.contains(&i) && given(i));
        let mut scans = [Scan::default(); FIELDS.len()];
        for (i, scan) in scans.iter_mut().enumerate() {
            *scan = self.scan_part(at, i, node(i), drawn(i))?;
        }
        let scan = |i: usize| scans.get(i).copied().unwrap_or_default();
        let need = |cx: &Self, i: usize| {
            let s = scan(i);
            let Some(node) = s.node else {
                return Err(cx.part_error(at, None, field(i), PartWhy::Missing));
            };
            let need = u32::try_from(LANES).unwrap_or(u32::MAX);
            if s.len < need || (i == NOTE && s.len != need) {
                let why = PartWhy::Length { len: s.len, need };
                return Err(cx.part_error(at, Some(node), field(i), why));
            }
            Ok(())
        };
        let mut parts = [0; PARTS];
        for (slot, &p) in parts.iter_mut().zip(ln.iter().chain(&hcn)) {
            *slot = p;
        }
        for i in parts.into_iter().filter(|&i| drawn(i)) {
            need(self, i)?;
        }

        let mut plan = NotePartsPlan {
            nodes: [[0; PARTS]; LANES],
            fields: parts.map(field),
            given: parts.map(drawn),
            hidden: scan(HIDDEN).len > 0,
            processed: {
                let p = scan(PROCESSED);
                std::array::from_fn(|u| {
                    let given = u32::try_from(u).is_ok_and(|u| u < p.len);
                    p.first.get(u).copied().filter(|_| given)
                })
            },
        };
        for (u, lane) in plan.nodes.iter_mut().enumerate() {
            for (slot, &p) in lane.iter_mut().zip(&parts) {
                *slot = scan(p).first.get(u).copied().unwrap_or_default();
            }
        }
        Ok(plan)
    }

    pub(super) fn note_sizes(&self, field: Option<u32>) -> Result<[Option<Q>; LANES], ImportError> {
        let mut out = [None; LANES];
        let Some(f) = field else {
            return Ok(out);
        };
        let arena = &self.def.arena;
        if !arena.is_array(f) {
            return Err(self.def.type_error(f, "size", "an array"));
        }
        for (i, c) in arena.children(f).enumerate() {
            let num = arena.scalar(c);
            match num {
                Scalar::Long(_) | Scalar::Double(_) | Scalar::Int(_) | Scalar::Float(_) => {}
                Scalar::Callable => return Err(self.def.callable_error(c, "size")),
                _ => return Err(self.def.type_error(c, "size", "a number")),
            }
            if let Some(slot) = out.get_mut(i) {
                let q = match num {
                    Scalar::Long(raw) | Scalar::Double(raw) => Q::decimal(raw),
                    Scalar::Int(v) => Some(Q::int(v)),
                    Scalar::Float(v) => Q::float(v),
                    _ => None,
                };
                let q = q.ok_or_else(|| self.range(self.arena_span(c), "size"))?;
                *slot = Some(q);
            }
        }
        Ok(out)
    }
}
