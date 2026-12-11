#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use etagere::{AllocId, AllocatorOptions, AtlasAllocator, size2};
use skin_model::{
    FontRef, FrameUv, GUTTER, MAX_TEXT_EM_PX, Skin, TextImage, TextRequest, TextSlots,
};

use crate::outline::{LineBounds, LineFit, LineLayout, TextNote};

pub const MAX_TEXT_ENTRIES: usize = 320;
pub const MAX_ALIASES: usize = 320;
pub const MAX_ROUNDS: u32 = 8;
const ALIGN: u32 = skin_model::ALIGN;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LineKey {
    scope: u64,
    font: FontRef,
    text: String,
    em: u32,
}

impl LineKey {
    fn of(req: &TextRequest, em: f32, scope: u64) -> Self {
        Self {
            scope,
            font: req.font,
            text: req.text.clone(),
            em: em.to_bits(),
        }
    }
}

#[derive(Debug)]
struct Entry {
    key: LineKey,
    id: AllocId,
    rect: [u32; 4],
    size: [u32; 2],
    ink: [f32; 4],
    advance: f32,
    published: bool,
    used: u64,
}

#[derive(Debug)]
struct Alias {
    key: LineKey,
    line: LineKey,
    used: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Held {
    slot: u16,
    alias: LineKey,
    line: LineKey,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Holder {
    lines: Vec<Held>,
}

impl Holder {
    pub(crate) fn bytes(&self) -> usize {
        let strings: usize = self
            .lines
            .iter()
            .map(|h| h.alias.text.capacity() + h.line.text.capacity())
            .sum();
        self.lines.capacity() * size_of::<Held>() + strings
    }

    fn holds(&self, key: &LineKey) -> bool {
        self.lines.iter().any(|h| &h.line == key)
    }

    fn uses(&self, alias: &LineKey) -> bool {
        self.lines.iter().any(|h| &h.alias == alias)
    }

    pub(crate) fn release_named(&mut self, skin: &Skin, which: TextSlots) {
        self.lines.retain(|h| !skin.names_text_slot(which, h.slot));
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.lines.extend(other.lines);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextCounts {
    pub rounds: u32,
    pub evictions: u32,
    pub hits: u32,
    pub placements: u32,
}

#[derive(Debug)]
enum Slot {
    Line { alias: LineKey, line: LineKey },
    None(Option<TextNote>),
}

#[derive(Debug)]
pub(crate) struct Placement {
    slots: Vec<(u16, Slot)>,
    pub(crate) new: Vec<NewLine>,
    pub(crate) counts: TextCounts,
}

impl Placement {
    pub(crate) fn bytes(&self) -> u64 {
        let lists = self.slots.capacity() * size_of::<(u16, Slot)>();
        let strings: usize = self
            .slots
            .iter()
            .map(|(_, s)| match s {
                Slot::Line { alias, line } => alias.text.capacity() + line.text.capacity(),
                Slot::None(_) => 0,
            })
            .sum();
        u64::try_from(lists + strings).unwrap_or(u64::MAX)
    }
}

#[derive(Debug)]
pub(crate) struct NewLine {
    key: LineKey,
    pub(crate) rect: [u32; 4],
    pub(crate) layout: LineLayout,
}

pub(crate) struct TextCache {
    alloc: Option<AtlasAllocator>,
    side: u32,
    layer: u16,
    entries: Vec<Entry>,
    aliases: Vec<Alias>,
    clock: u64,
    scope: u64,
}

impl std::fmt::Debug for TextCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextCache")
            .field("side", &self.side)
            .field("layer", &self.layer)
            .field("entries", &self.entries)
            .field("aliases", &self.aliases)
            .finish_non_exhaustive()
    }
}

impl TextCache {
    pub(crate) fn none() -> Self {
        Self {
            alloc: None,
            side: 0,
            layer: 0,
            entries: Vec::new(),
            aliases: Vec::new(),
            clock: 0,
            scope: 0,
        }
    }

    pub(crate) fn new(side: u32, layer: u16) -> Self {
        let s = i32::try_from(side).unwrap_or(0);
        let a = i32::try_from(ALIGN).unwrap_or(1);
        let alloc = AtlasAllocator::with_options(
            size2(s, s),
            &AllocatorOptions {
                alignment: size2(a, a),
                vertical_shelves: false,
                num_columns: 1,
            },
        );
        Self {
            alloc: Some(alloc),
            side,
            layer,
            ..Self::none()
        }
    }

    pub(crate) fn abandon(&mut self) {
        let side = self.side;
        *self = Self::none();
        self.side = side;
    }

    #[cfg(test)]
    pub(crate) fn closed(&self) -> bool {
        self.alloc.is_none()
    }

    #[cfg(test)]
    pub(crate) fn unpublished(&self) -> usize {
        self.entries.iter().filter(|e| !e.published).count()
    }

    pub(crate) const fn side(&self) -> u32 {
        self.side
    }

    #[cfg(test)]
    pub(crate) fn free(&self) -> i64 {
        self.alloc.as_ref().map_or(0, |a| i64::from(a.free_space()))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn rects(&self) -> Vec<(String, [u32; 4], [u32; 2])> {
        self.entries
            .iter()
            .map(|e| (e.key.text.clone(), e.rect, e.size))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn aliases(&self) -> usize {
        self.aliases.len()
    }

    pub(crate) fn bytes(&self) -> u64 {
        let lists = self.entries.capacity() * size_of::<Entry>()
            + self.aliases.capacity() * size_of::<Alias>();
        let strings: usize = self
            .entries
            .iter()
            .map(|e| e.key.text.capacity())
            .chain(
                self.aliases
                    .iter()
                    .map(|a| a.key.text.capacity() + a.line.text.capacity()),
            )
            .sum();
        u64::try_from(lists + strings).unwrap_or(u64::MAX)
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn entry(&self, key: &LineKey) -> Option<&Entry> {
        self.entries.iter().find(|e| &e.key == key)
    }

    pub(crate) fn place(
        &mut self,
        requests: &[TextRequest],
        bounds: LineBounds,
        held: &[&Holder],
        scope: u64,
        mut layout: impl FnMut(&TextRequest, f32, LineBounds) -> LineFit,
    ) -> Placement {
        self.scope = scope;
        let mut counts = TextCounts::default();
        if self.alloc.is_none() {
            let slots = requests
                .iter()
                .map(|r| (r.slot, Slot::None(Some(TextNote::LayerFull))));
            return Placement {
                slots: slots.collect(),
                new: Vec::new(),
                counts,
            };
        }
        for round in 0..MAX_ROUNDS {
            counts.rounds = round + 1;
            let cap = MAX_TEXT_EM_PX / f32::from(1_u16 << round);
            if let Some(p) = self.round(
                requests,
                bounds,
                held,
                cap,
                round == 0,
                &mut layout,
                &mut counts,
            ) {
                return p;
            }
        }
        let mut slots = Vec::with_capacity(requests.len());
        for r in requests {
            let alias = LineKey::of(r, r.em_px, self.scope);
            let line = self
                .aliases
                .iter()
                .find(|a| a.key == alias)
                .map(|a| a.line.clone())
                .unwrap_or_else(|| alias.clone());
            let hit = self.entry(&line).is_some_and(|e| e.published);
            if hit {
                counts.hits += 1;
                slots.push((r.slot, Slot::Line { alias, line }));
            } else {
                slots.push((r.slot, Slot::None(Some(TextNote::LayerFull))));
            }
        }
        Placement {
            slots,
            new: Vec::new(),
            counts,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one round's inputs, private to `place`"
    )]
    fn round(
        &mut self,
        requests: &[TextRequest],
        bounds: LineBounds,
        held: &[&Holder],
        cap: f32,
        first: bool,
        layout: &mut impl FnMut(&TextRequest, f32, LineBounds) -> LineFit,
        counts: &mut TextCounts,
    ) -> Option<Placement> {
        let mut slots = Vec::with_capacity(requests.len());
        let mut new: Vec<NewLine> = Vec::new();
        let mut pins: Vec<LineKey> = Vec::new();
        let hits_before = counts.hits;
        for r in requests {
            let alias = LineKey::of(r, r.em_px, self.scope);
            let em = r.em_px.min(cap);
            let mut key = LineKey::of(r, em, self.scope);
            if first
                && let Some(a) = self.aliases.iter().find(|a| a.key == alias)
                && self.entry(&a.line).is_some_and(|e| e.published)
            {
                key = a.line.clone();
            }
            let found = pins.contains(&key) || self.entry(&key).is_some_and(|e| e.published);
            if !found && self.entry(&key).is_some() {
                self.release(&key);
            }
            if found {
                counts.hits += 1;
                if !pins.contains(&key) {
                    pins.push(key.clone());
                }
                slots.push((r.slot, Slot::Line { alias, line: key }));
                continue;
            }
            let line = match layout(r, em, bounds) {
                LineFit::Fits(l) => l,
                LineFit::Empty => {
                    slots.push((r.slot, Slot::None(None)));
                    continue;
                }
                LineFit::Refused(note) => {
                    slots.push((r.slot, Slot::None(Some(note))));
                    continue;
                }
            };
            let Some(rect) = self.allocate(&key, &line, held, &pins, counts) else {
                for n in new.drain(..) {
                    self.release(&n.key);
                }
                counts.hits = hits_before;
                return None;
            };
            pins.push(key.clone());
            slots.push((
                r.slot,
                Slot::Line {
                    alias,
                    line: key.clone(),
                },
            ));
            new.push(NewLine {
                key,
                rect,
                layout: line,
            });
        }
        counts.placements = u32::try_from(new.len()).unwrap_or(u32::MAX);
        Some(Placement {
            slots,
            new,
            counts: *counts,
        })
    }

    fn allocate(
        &mut self,
        key: &LineKey,
        line: &LineLayout,
        held: &[&Holder],
        pins: &[LineKey],
        counts: &mut TextCounts,
    ) -> Option<[u32; 4]> {
        let [w, h] = line.size;
        let pad = |v: u32| v.checked_add(2 * GUTTER)?.checked_next_multiple_of(ALIGN);
        let (pw, ph) = (pad(w)?, pad(h)?);
        let size = size2(i32::try_from(pw).ok()?, i32::try_from(ph).ok()?);
        loop {
            if self.entries.len() < MAX_TEXT_ENTRIES
                && let Some(a) = self.alloc.as_mut()?.allocate(size)
            {
                let r = a.rectangle;
                let rect = [r.min.x, r.min.y, r.width(), r.height()].map(|v| u32::try_from(v).ok());
                let [Some(x), Some(y), Some(rw), Some(rh)] = rect else {
                    self.alloc.as_mut()?.deallocate(a.id);
                    return None;
                };
                let aligned = [x, y, rw, rh].iter().all(|v| v % ALIGN == 0);
                if !aligned || rw < pw || rh < ph || x + rw > self.side || y + rh > self.side {
                    self.alloc.as_mut()?.deallocate(a.id);
                    return None;
                }
                let used = self.tick();
                self.entries.push(Entry {
                    key: key.clone(),
                    id: a.id,
                    rect: [x, y, rw, rh],
                    size: [w, h],
                    ink: line.ink,
                    advance: line.advance,
                    published: false,
                    used,
                });
                return Some([x, y, rw, rh]);
            }
            let victim = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.published)
                .filter(|(_, e)| !pins.contains(&e.key))
                .filter(|(_, e)| !held.iter().any(|h| h.holds(&e.key)))
                .min_by_key(|(_, e)| e.used)
                .map(|(i, _)| i)?;
            let key = self.entries.get(victim)?.key.clone();
            self.release(&key);
            counts.evictions += 1;
        }
    }

    fn release(&mut self, key: &LineKey) {
        if let Some(i) = self.entries.iter().position(|e| &e.key == key) {
            let e = self.entries.swap_remove(i);
            if let Some(a) = self.alloc.as_mut() {
                a.deallocate(e.id);
            }
        }
        self.aliases.retain(|a| &a.line != key);
    }

    pub(crate) fn publish(
        &mut self,
        placement: Placement,
        slots: usize,
        held: &[&Holder],
    ) -> (Vec<Option<TextImage>>, Holder, Vec<(u16, TextNote)>) {
        for n in &placement.new {
            if let Some(e) = self.entries.iter_mut().find(|e| e.key == n.key) {
                e.published = true;
            }
        }
        let now = self.tick();
        let mut holder = Holder::default();
        for (slot, s) in &placement.slots {
            let Slot::Line { alias, line } = s else {
                continue;
            };
            match self.aliases.iter_mut().find(|a| &a.key == alias) {
                Some(a) => {
                    a.line = line.clone();
                    a.used = now;
                }
                None => self.aliases.push(Alias {
                    key: alias.clone(),
                    line: line.clone(),
                    used: now,
                }),
            }
            holder.lines.push(Held {
                slot: *slot,
                alias: alias.clone(),
                line: line.clone(),
            });
        }
        while self.aliases.len() > MAX_ALIASES {
            let current = &holder;
            let Some(i) = self
                .aliases
                .iter()
                .enumerate()
                .filter(|(_, a)| !current.uses(&a.key) && !held.iter().any(|h| h.uses(&a.key)))
                .min_by_key(|(_, a)| a.used)
                .map(|(i, _)| i)
            else {
                break;
            };
            self.aliases.swap_remove(i);
        }
        let mut lines = vec![None; slots];
        let mut notes = Vec::new();
        for (slot, s) in placement.slots {
            match s {
                Slot::Line { line: key, .. } => {
                    let image = self.entry(&key).and_then(|e| self.image(e));
                    if let Some(e) = self.entries.iter_mut().find(|e| e.key == key) {
                        e.used = now;
                    }
                    if let Some(l) = lines.get_mut(usize::from(slot)) {
                        *l = image;
                    }
                }
                Slot::None(Some(note)) => notes.push((slot, note)),
                Slot::None(None) => {}
            }
        }
        (lines, holder, notes)
    }

    pub(crate) fn rollback(&mut self, placement: &Placement) {
        for n in &placement.new {
            self.release(&n.key);
        }
    }

    fn image(&self, e: &Entry) -> Option<TextImage> {
        let side = self.side as f32;
        let [x, y, ..] = e.rect;
        let [w, h] = e.size;
        let (l, t) = (x + GUTTER, y + GUTTER);
        let uv = FrameUv {
            uv: [l, t, l + w, t + h].map(|v| v as f32 / side),
            layer: self.layer,
        };
        TextImage::new(uv, e.ink, e.advance)
    }
}

#[cfg(test)]
mod tests {
    use skin_model::{FontRef, TextImage, TextRequest};

    use super::{Holder, MAX_ALIASES, MAX_ROUNDS, TextCache, TextCounts};
    use crate::outline::{LineBounds, LineFit, LineLayout, TextNote};

    fn req(slot: u16, text: &str, em: f32) -> TextRequest {
        TextRequest {
            slot,
            text: text.to_owned(),
            font: FontRef::Default,
            em_px: em,
        }
    }

    fn line(w: u32, h: u32, em: f32) -> LineFit {
        LineFit::Fits(LineLayout {
            font: FontRef::Default,
            size: [w, h],
            ink: [0.0, 0.0, 1.0, 1.0],
            advance: 1.0,
            raster_em: em,
            glyphs: Box::new([]),
        })
    }

    const SIDE: u32 = 2_048;

    fn bounds() -> LineBounds {
        LineBounds::for_side(SIDE)
    }

    type Settled = (
        Vec<Option<TextImage>>,
        Holder,
        Vec<(u16, TextNote)>,
        TextCounts,
    );

    fn settle(
        c: &mut TextCache,
        reqs: &[TextRequest],
        held: &[&Holder],
        layout: impl FnMut(&TextRequest, f32, LineBounds) -> LineFit,
    ) -> Settled {
        let p = c.place(reqs, bounds(), held, 0, layout);
        let counts = p.counts;
        let (lines, holder, notes) = c.publish(p, 64, held);
        (lines, holder, notes, counts)
    }

    #[test]
    fn own_pins_hold_within_a_round() {
        let mut c = TextCache::new(SIDE, 2);
        let half = |_: &TextRequest, em: f32, _: LineBounds| line(2_032, 1_000, em);
        settle(&mut c, &[req(0, "A", 64.0)], &[], half);
        settle(&mut c, &[req(0, "C", 64.0)], &[], half);
        let a = c.entries.iter().find(|e| e.key.text == "A").unwrap().rect;
        let reqs = [req(0, "A", 64.0), req(1, "B", 64.0)];
        let (lines, _, notes, counts) = settle(&mut c, &reqs, &[], half);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!((counts.rounds, counts.evictions, counts.hits), (1, 1, 1));
        assert!(lines[0].is_some() && lines[1].is_some());
        let kept = c.entries.iter().find(|e| e.key.text == "A").unwrap();
        assert_eq!(kept.rect, a);
        assert!(!c.entries.iter().any(|e| e.key.text == "C"));
    }

    #[test]
    fn rollback_releases_only_new() {
        let mut c = TextCache::new(SIDE, 2);
        let small = |_: &TextRequest, em: f32, _: LineBounds| line(100, 50, em);
        let (_, outside, _, _) = settle(&mut c, &[req(0, "A", 100.0)], &[], small);
        let free = c.free();
        let reqs = [
            req(0, "A", 100.0),
            req(1, "B", 100.0),
            req(2, "B", 100.0),
            req(3, "C", 100.0),
        ];
        let p = c.place(&reqs, bounds(), &[&outside], 0, small);
        assert_eq!(p.new.len(), 2, "duplicate keys share one entry");
        assert_eq!(c.len(), 3);
        c.rollback(&p);
        assert_eq!(c.len(), 1);
        assert_eq!(c.free(), free);
        assert!(c.entries.iter().all(|e| e.key.text == "A" && e.published));
    }

    #[test]
    fn an_unsettled_placement_is_no_hit() {
        let mut c = TextCache::new(SIDE, 2);
        let small = |_: &TextRequest, em: f32, _: LineBounds| line(100, 50, em);
        let free = c.free();
        let reqs = [req(0, "A", 100.0), req(1, "A", 100.0)];
        let dropped = c.place(&reqs, bounds(), &[], 0, small);
        assert_eq!(dropped.new.len(), 1);
        drop(dropped);
        let p = c.place(&reqs, bounds(), &[], 0, small);
        assert_eq!(
            (p.counts.hits, p.new.len()),
            (1, 1),
            "only its own line hits"
        );
        assert_eq!((c.len(), c.unpublished()), (1, 1));
        c.rollback(&p);
        assert_eq!((c.len(), c.free()), (0, free));
    }

    #[test]
    fn exhaustion_with_pinned_space() {
        let mut c = TextCache::new(SIDE, 2);
        let full = |_: &TextRequest, em: f32, _: LineBounds| line(2_032, 496, em);
        let reqs: Vec<_> = (0..4).map(|i| req(i, &format!("{i}"), 64.0)).collect();
        let (_, held, notes, _) = settle(&mut c, &reqs, &[], full);
        assert!(notes.is_empty(), "{notes:?}");
        let reqs = [req(0, "0", 64.0), req(1, "x", 64.0)];
        let (lines, _, notes, counts) = settle(&mut c, &reqs, &[&held], full);
        assert_eq!(counts.rounds, MAX_ROUNDS);
        assert!(lines[0].is_some(), "a published hit keeps its line");
        assert_eq!(lines[1], None);
        assert_eq!(notes, [(1, TextNote::LayerFull)]);
        assert_eq!(c.len(), 4);
    }

    #[test]
    fn alias_cap_and_protection() {
        let mut c = TextCache::new(SIDE, 2);
        let big = |_: &TextRequest, em: f32, _: LineBounds| {
            if em > 128.0 {
                line(2_032, 1_000, em)
            } else {
                line(64, 32, em)
            }
        };
        let reqs = [req(0, "T", 200.0), req(1, "T", 220.0), req(2, "U", 230.0)];
        let p = c.place(&reqs, bounds(), &[], 0, big);
        assert_eq!(p.counts.rounds, 2);
        let (_, protected, _) = c.publish(p, 64, &[]);
        assert_eq!(c.len(), 2, "200 and 220 alias one entry");
        assert_eq!(c.aliases(), 3);
        let p = c.place(&reqs[..2], bounds(), &[], 0, big);
        assert_eq!((p.counts.hits, p.new.len(), p.counts.rounds), (2, 0, 1));
        c.rollback(&p);
        let small = |_: &TextRequest, em: f32, _: LineBounds| line(8, 8, em);
        for i in 0..MAX_ALIASES {
            let r = req(0, &format!("h{}", i % 8), 10.0 + (i / 8) as f32);
            let p = c.place(std::slice::from_ref(&r), bounds(), &[&protected], 0, small);
            c.publish(p, 64, &[&protected]);
            assert!(c.aliases() <= MAX_ALIASES);
        }
        assert_eq!(c.aliases(), MAX_ALIASES);
        for a in protected.lines.iter().map(|h| &h.alias) {
            assert!(c.aliases.iter().any(|x| &x.key == a), "{a:?} pruned");
        }
        let oldest = 10.0_f32.to_bits();
        assert!(
            !c.aliases
                .iter()
                .any(|x| x.key.text == "h0" && x.key.em == oldest)
        );
    }
}
