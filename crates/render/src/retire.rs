#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Instant;

use skin_model::{AtlasId, PackedPages, ScreenKind};

use super::Resources;
use crate::PlaySkin;
use crate::chart_pool::RetiredPool;
use crate::decl::{DeclSkin, Installation, LoadingPresentation, SkinBundle, pages_bytes};
use crate::skin_atlas::AtlasTexture;
use crate::staging::Staging;
use crate::text_cache::{Holder, TextCache};

pub(super) const ENTRIES: usize = 12;

#[cfg(any(test, feature = "dev-tools"))]
pub const RECORD_LEN: usize = 64;

#[expect(
    clippy::large_enum_variant,
    reason = "the list's entries are made once and filled in place, which boxing would make allocate"
)]
pub(super) enum Entry {
    Free,
    Reserved(Hold),
    Filled(Filled),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hold {
    Standing(ScreenKind),
    Staging(ScreenKind),
    PoolOp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Replaced,
    Other,
    RetiredPool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Pool,
    Array,
    Light,
}

pub(super) struct Filled {
    pub(super) array: Array,
    pub(super) pool: Option<PoolPart>,
    pub(super) cpu: Option<CpuParts>,
    pub(super) id: Option<AtlasId>,
    pub(super) kind: ScreenKind,
    pub(super) charge: u64,
    pub(super) last_use: u64,
    pub(super) seq: u64,
    pub(super) class: Class,
}

impl Filled {
    pub(super) const fn new(array: Array, kind: ScreenKind, class: Class) -> Self {
        Self {
            array,
            pool: None,
            cpu: None,
            id: None,
            kind,
            charge: 0,
            last_use: 0,
            seq: 0,
            class,
        }
    }

    fn heavy(&self) -> bool {
        self.pool.is_some() || self.array.heavy()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn due(&self, seen: u64) -> bool {
        self.last_use <= seen && self.array.settled()
    }

    pub(super) fn gpu_bytes(&self) -> u64 {
        self.array
            .bytes()
            .saturating_add(self.pool.as_ref().map_or(0, |p| p.pool.bytes()))
    }
}

pub(super) struct PoolPart {
    pub(super) pool: RetiredPool,
    #[expect(
        dead_code,
        reason = "held until the pool's destruction, which drops it"
    )]
    pub(super) bind: Option<wgpu::BindGroup>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "held in the list's preallocated entries and moved in place, which boxing would make allocate"
)]
pub(super) enum Array {
    Resources(Resources),
    Own(Box<Resources>),
    Pages {
        atlas: AtlasTexture,
        #[expect(
            dead_code,
            reason = "held until the entry's destruction, which drops it"
        )]
        atlas_bind: wgpu::BindGroup,
        text_cache: TextCache,
    },
    Refused {
        atlas: AtlasTexture,
        #[expect(
            dead_code,
            reason = "held until the entry's destruction, which drops it"
        )]
        atlas_bind: wgpu::BindGroup,
        #[expect(
            dead_code,
            reason = "held until the entry's destruction, which drops it"
        )]
        instances: Option<wgpu::Buffer>,
    },
    Layout {
        staging: Staging,
        #[expect(
            dead_code,
            reason = "held until the entry's destruction, which drops it"
        )]
        instances: wgpu::Buffer,
        #[expect(
            dead_code,
            reason = "held until the entry's destruction, which drops it"
        )]
        bind: Option<wgpu::BindGroup>,
    },
    Residing(crate::residency::Residing),
    None,
    #[cfg(test)]
    Fake {
        heavy: bool,
    },
}

impl Array {
    const fn heavy(&self) -> bool {
        match self {
            Self::Resources(_)
            | Self::Own(_)
            | Self::Pages { .. }
            | Self::Refused { .. }
            | Self::Residing(_) => true,
            Self::Layout { .. } | Self::None => false,
            #[cfg(test)]
            Self::Fake { heavy } => *heavy,
        }
    }

    #[cfg(feature = "dev-tools")]
    const fn probe_kind(&self) -> (i64, &'static str) {
        match self {
            Self::Pages { .. } => (1, "dr:pages_us"),
            Self::Resources(_) => (2, "dr:slot_us"),
            Self::Layout { .. } => (3, "dr:layout_us"),
            Self::Own(_) => (4, "dr:own_us"),
            Self::Refused { .. } => (5, "dr:refused_us"),
            Self::None => (6, "dr:cpu_us"),
            Self::Residing(_) => (7, "dr:residing_us"),
            #[cfg(test)]
            Self::Fake { .. } => (-1, "dr:fake_us"),
        }
    }

    pub(super) fn atlas(&self) -> Option<&AtlasTexture> {
        match self {
            Self::Resources(r) => Some(&r.atlas),
            Self::Own(r) => Some(&r.atlas),
            Self::Pages { atlas, .. } | Self::Refused { atlas, .. } => Some(atlas),
            Self::Layout { .. } | Self::None | Self::Residing(_) => None,
            #[cfg(test)]
            Self::Fake { .. } => None,
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn settled(&self) -> bool {
        match self {
            Self::Residing(r) => r.done(),
            _ => true,
        }
    }

    pub(super) fn bytes(&self) -> u64 {
        match self {
            Self::Resources(r) => r
                .atlas
                .bytes()
                .saturating_add(r.staging.bytes())
                .saturating_add(r.text_cache.bytes()),
            Self::Own(r) => r
                .atlas
                .bytes()
                .saturating_add(r.staging.bytes())
                .saturating_add(r.text_cache.bytes()),
            Self::Pages {
                atlas, text_cache, ..
            } => atlas.bytes().saturating_add(text_cache.bytes()),
            Self::Refused { atlas, .. } => atlas.bytes(),
            Self::Layout { staging, .. } => staging.bytes(),
            Self::None => 0,
            Self::Residing(r) => r.bytes,
            #[cfg(test)]
            Self::Fake { .. } => 0,
        }
    }
}

#[derive(Default)]
pub struct CpuParts {
    pub(super) installation: Option<Installation>,
    pub(super) pages: Option<Arc<PackedPages>>,
    pub(super) skin: Option<Box<dyn PlaySkin>>,
    pub(super) staged: Option<DeclSkin>,
    pub(super) holders: [Holder; 2],
}

const _: fn() = || {
    fn sent<T: Send>() {}
    sent::<CpuParts>();
};

impl std::fmt::Debug for CpuParts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CpuParts")
            .field("id", &self.id())
            .field("bytes", &self.pages_bytes())
            .finish_non_exhaustive()
    }
}

impl CpuParts {
    #[must_use]
    pub fn id(&self) -> Option<AtlasId> {
        self.installation
            .as_ref()
            .map(|i| i.bundle().atlas_id())
            .or_else(|| self.pages.as_ref().map(|p| p.id()))
            .or_else(|| self.staged.as_ref().map(|s| s.bundle().atlas_id()))
    }

    #[must_use]
    pub fn pages_bytes(&self) -> u64 {
        self.installation
            .as_ref()
            .map(|i| i.bundle().shared_bytes())
            .or_else(|| self.pages.as_ref().map(|p| pages_bytes(p)))
            .or_else(|| self.staged.as_ref().map(|s| s.bundle().shared_bytes()))
            .unwrap_or(0)
    }

    pub(super) fn bundle(&self) -> Option<&Arc<SkinBundle>> {
        self.installation
            .as_ref()
            .map(Installation::bundle)
            .or_else(|| self.staged.as_ref().map(DeclSkin::bundle))
    }

    pub(super) fn loading(&self) -> Option<&LoadingPresentation> {
        self.installation
            .as_ref()
            .map(Installation::loading)
            .or_else(|| self.staged.as_ref().map(DeclSkin::loading))
    }

    pub(super) fn own_bytes(&self, loading: bool) -> u64 {
        let bytes = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        let presentation = self
            .loading()
            .filter(|_| loading)
            .map_or(0, LoadingPresentation::bytes);
        let bundle = self.bundle().map_or(0, |b| b.resident_bytes());
        let staged = self.staged.as_ref().map_or(0, DeclSkin::attempt_bytes);
        let skin = self.skin.as_ref().map_or(0, |s| s.attempt_bytes());
        let holders = self
            .holders
            .iter()
            .fold(0u64, |sum, h| sum.saturating_add(bytes(h.bytes())));
        presentation
            .saturating_add(bundle)
            .saturating_add(staged)
            .saturating_add(skin)
            .saturating_add(holders)
    }
}

#[derive(Debug)]
pub struct Handoff {
    pub entry: usize,
    pub id: Option<AtlasId>,
    pub kind: ScreenKind,
    pub bytes: u64,
    pub cpu: CpuParts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Destruction {
    pub kind: ScreenKind,
    pub id: Option<AtlasId>,
    pub part: Part,
    pub cpu_dropped: bool,
    pub freed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Destroyed {
    pub heavy: Option<Destruction>,
    pub light: u32,
    pub cpu_dropped: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeavyOps {
    pub count: u64,
    pub last_end: Option<Instant>,
}

#[cfg(any(test, feature = "dev-tools"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DestroyRecord {
    pub kind: ScreenKind,
    pub id: Option<AtlasId>,
    pub class: Class,
    pub part: Part,
    pub last_use: u64,
    pub seen: u64,
    pub thread: std::thread::ThreadId,
    pub cpu_dropped: bool,
    pub in_call: bool,
    pub took: std::time::Duration,
}

#[cfg(any(test, feature = "dev-tools"))]
struct Record {
    at: [Option<DestroyRecord>; RECORD_LEN],
    total: usize,
}

pub(super) struct Retirements {
    entries: Box<[Entry; ENTRIES]>,
    seq: u64,
    result_changes: u64,
    #[cfg(any(test, feature = "dev-tools"))]
    record: Box<Record>,
    #[cfg(feature = "dev-tools")]
    probe: Option<wgpu::Device>,
}

impl Retirements {
    pub(super) fn new() -> Self {
        Self {
            entries: Box::new(std::array::from_fn(|_| Entry::Free)),
            seq: 0,
            result_changes: 0,
            #[cfg(any(test, feature = "dev-tools"))]
            record: Box::new(Record {
                at: [None; RECORD_LEN],
                total: 0,
            }),
            #[cfg(feature = "dev-tools")]
            probe: None,
        }
    }

    #[cfg(feature = "dev-tools")]
    pub(super) fn set_probe(&mut self, d: wgpu::Device) {
        self.probe = Some(d);
    }

    pub(super) fn reserve(&mut self, hold: Hold) -> Option<usize> {
        let (i, e) = self
            .entries
            .iter_mut()
            .enumerate()
            .find(|(_, e)| matches!(e, Entry::Free))?;
        *e = Entry::Reserved(hold);
        Some(i)
    }

    pub(super) fn free(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e, Entry::Free))
            .count()
    }

    pub(super) fn reserved(&self, hold: Hold) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| matches!(e, Entry::Reserved(h) if *h == hold))
    }

    pub(super) fn is_reserved(&self, i: usize) -> bool {
        matches!(self.entries.get(i), Some(Entry::Reserved(_)))
    }

    pub(super) fn hold_of(&self, i: usize) -> Option<Hold> {
        match self.entries.get(i) {
            Some(Entry::Reserved(h)) => Some(*h),
            _ => None,
        }
    }

    pub(super) fn release(&mut self, i: usize) {
        if let Some(e) = self.entries.get_mut(i)
            && matches!(e, Entry::Reserved(_))
        {
            *e = Entry::Free;
        }
    }

    pub(super) fn rehold(&mut self, i: usize, hold: Hold) {
        if let Some(Entry::Reserved(h)) = self.entries.get_mut(i) {
            *h = hold;
        }
    }

    #[expect(
        clippy::result_large_err,
        reason = "the entry comes back to its caller in place; boxing it would allocate"
    )]
    pub(super) fn fill(&mut self, i: usize, mut f: Filled) -> Result<(), Filled> {
        let Some(e) = self.entries.get_mut(i) else {
            return Err(f);
        };
        if !matches!(e, Entry::Reserved(_)) {
            return Err(f);
        }
        self.seq += 1;
        f.seq = self.seq;
        if f.kind == ScreenKind::Result {
            self.result_changes += 1;
        }
        *e = Entry::Filled(f);
        Ok(())
    }

    pub(super) fn filled_entries(&self) -> impl Iterator<Item = (usize, &Filled)> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| match e {
                Entry::Filled(f) => Some((i, f)),
                _ => None,
            })
    }

    pub(super) fn charged(&self) -> u64 {
        self.filled_entries()
            .filter(|(_, f)| f.class != Class::RetiredPool)
            .fold(0, |sum, (_, f)| sum.saturating_add(f.charge))
    }

    pub(super) fn retired_pool(&self) -> u64 {
        self.filled_entries()
            .filter(|(_, f)| f.class == Class::RetiredPool)
            .fold(0, |sum, (_, f)| sum.saturating_add(f.charge))
    }

    pub(super) fn retired_pool_entry(&self) -> Option<usize> {
        self.filled_entries()
            .find(|(_, f)| f.class == Class::RetiredPool)
            .map(|(i, _)| i)
    }

    pub(super) fn pool_held(&self) -> bool {
        self.filled_entries()
            .any(|(_, f)| f.class == Class::RetiredPool || f.pool.is_some())
    }

    pub(super) fn oldest(&self, charged: bool) -> Option<usize> {
        self.filled_entries()
            .filter(|(_, f)| f.array.settled())
            .filter(|(_, f)| !charged || f.class != Class::RetiredPool)
            .min_by_key(|(_, f)| f.seq)
            .map(|(i, _)| i)
    }

    pub(super) fn residing(&self) -> Option<(usize, bms_model::TimeUs)> {
        let mut n = 0_usize;
        let mut oldest: Option<bms_model::TimeUs> = None;
        for (_, f) in self.filled_entries() {
            if let Array::Residing(r) = &f.array
                && !r.done()
            {
                n += 1;
                oldest =
                    Some(oldest.map_or(r.requested, |o| bms_model::TimeUs(o.0.min(r.requested.0))));
            }
        }
        oldest.map(|o| (n, o))
    }

    pub(super) fn residing_pending(&self) -> bool {
        self.filled_entries().any(|(_, f)| !f.array.settled())
    }

    #[cfg(test)]
    pub(super) fn filled(&self) -> u32 {
        let n = self.filled_entries().count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    pub(super) fn filled_for_cutoff(&self, now: bms_model::TimeUs) -> u32 {
        let n = self
            .filled_entries()
            .filter(|(_, f)| match &f.array {
                Array::Residing(r) => !r.deferred_at(now),
                _ => true,
            })
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    pub(super) fn unsettled_charge(&self) -> u64 {
        self.filled_entries()
            .filter(|(_, f)| !f.array.settled())
            .fold(0, |sum, (_, f)| sum.saturating_add(f.charge))
    }

    pub(super) fn take_residing(&mut self) -> Vec<crate::residency::Residing> {
        let mut out = Vec::new();
        for e in self.entries.iter_mut() {
            if matches!(e, Entry::Filled(f) if matches!(f.array, Array::Residing(_)))
                && let Entry::Filled(f) = std::mem::replace(e, Entry::Free)
                && let Array::Residing(r) = f.array
            {
                out.push(r);
            }
        }
        out
    }

    pub(super) fn last_use(&self, i: usize) -> Option<u64> {
        match self.entries.get(i) {
            Some(Entry::Filled(f)) => Some(f.last_use),
            _ => None,
        }
    }

    pub(super) fn due_heavy(&self, seen: u64) -> bool {
        self.filled_entries().any(|(_, f)| f.heavy() && f.due(seen))
    }

    pub(super) fn pending_completion(&self, seen: u64) -> bool {
        self.filled_entries().any(|(_, f)| !f.due(seen))
    }

    pub(super) fn ids(&self, kind: ScreenKind) -> [Option<AtlasId>; ENTRIES] {
        let mut out = [None; ENTRIES];
        for (o, e) in out.iter_mut().zip(self.entries.iter()) {
            if let Entry::Filled(f) = e
                && f.kind == kind
            {
                *o = f.id;
            }
        }
        out
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub(super) fn holding_cpu(&self) -> [bool; ENTRIES] {
        let mut out = [false; ENTRIES];
        for (o, e) in out.iter_mut().zip(self.entries.iter()) {
            *o = matches!(e, Entry::Filled(f) if f.cpu.is_some());
        }
        out
    }

    pub(super) const fn result_changes(&self) -> u64 {
        self.result_changes
    }

    fn next_heavy(&self, seen: u64) -> Option<usize> {
        self.filled_entries()
            .filter(|(_, f)| f.heavy() && f.due(seen))
            .min_by_key(|(_, f)| (f.class != Class::Replaced, f.seq))
            .map(|(i, _)| i)
    }

    pub(super) fn destroy_part(
        &mut self,
        i: usize,
        seen: u64,
        in_call: bool,
    ) -> Option<Destruction> {
        let e = self.entries.get_mut(i)?;
        let Entry::Filled(f) = e else {
            return None;
        };
        if !f.array.settled() {
            return None;
        }
        #[cfg(feature = "dev-tools")]
        let probe = self.probe.as_ref().filter(|_| crate::probe::on()).map(|d| {
            let (kind, timed) = match f.pool {
                Some(_) => (0, "dr:pool_us"),
                None => f.array.probe_kind(),
            };
            crate::probe::mark("dr:site", if in_call { 2 } else { 1 });
            crate::probe::mem(d, "dr:l0", "dr:n0", "dr:r0");
            crate::probe::mark("dr:kind", kind);
            (d, timed)
        });
        let began = Instant::now();
        #[cfg(feature = "dev-tools")]
        let p_span = crate::probe::Span::at(began);
        let (kind, id, class, last_use) = (f.kind, f.id, f.class, f.last_use);
        let (part, cpu_dropped, freed) = match f.pool.take() {
            Some(pool) => {
                drop(pool);
                let freed = matches!(f.array, Array::None) && f.cpu.is_none();
                if freed {
                    *e = Entry::Free;
                }
                (Part::Pool, false, freed)
            }
            None => {
                let heavy = f.array.heavy();
                let cpu = f.cpu.is_some();
                *e = Entry::Free;
                (if heavy { Part::Array } else { Part::Light }, cpu, true)
            }
        };
        let took = began.elapsed();
        #[cfg(feature = "dev-tools")]
        if let Some((d, timed)) = probe {
            crate::probe::mark(timed, crate::probe::us(p_span.elapsed()));
            crate::probe::mark("dr:with_cpu", i64::from(cpu_dropped));
            crate::probe::mem(d, "dr:l1", "dr:n1", "dr:r1");
            crate::probe::arm_post(8);
        }
        if kind == ScreenKind::Result {
            self.result_changes += 1;
        }
        #[cfg(any(test, feature = "dev-tools"))]
        self.note(DestroyRecord {
            kind,
            id,
            class,
            part,
            last_use,
            seen,
            thread: std::thread::current().id(),
            cpu_dropped,
            in_call,
            took,
        });
        #[cfg(not(any(test, feature = "dev-tools")))]
        let _ = (class, last_use, seen, in_call, took);
        Some(Destruction {
            kind,
            id,
            part,
            cpu_dropped,
            freed,
        })
    }

    pub(super) fn destroy_due(&mut self, seen: u64, heavy: bool) -> (Destroyed, bool) {
        let mut out = Destroyed::default();
        let mut ran = false;
        if heavy
            && let Some(i) = self.next_heavy(seen)
            && let Some(d) = self.destroy_part(i, seen, false)
        {
            ran = true;
            out.cpu_dropped += u32::from(d.cpu_dropped);
            out.heavy = Some(d);
        }
        for i in 0..ENTRIES {
            let light = matches!(
                self.entries.get(i),
                Some(Entry::Filled(f)) if !f.heavy() && f.due(seen)
            );
            if light && let Some(d) = self.destroy_part(i, seen, false) {
                out.light += 1;
                out.cpu_dropped += u32::from(d.cpu_dropped);
            }
        }
        (out, ran)
    }

    pub(super) fn take_handoff(&mut self, seen: u64) -> Option<Handoff> {
        let i = self
            .filled_entries()
            .filter(|(_, f)| f.cpu.is_some() && f.due(seen))
            .min_by_key(|(_, f)| f.seq)
            .map(|(i, _)| i)?;
        let Some(Entry::Filled(f)) = self.entries.get_mut(i) else {
            return None;
        };
        let cpu = f.cpu.take()?;
        let kind = f.kind;
        if kind == ScreenKind::Result {
            self.result_changes += 1;
        }
        Some(Handoff {
            entry: i,
            id: cpu.id(),
            kind,
            bytes: cpu.pages_bytes(),
            cpu,
        })
    }

    #[expect(
        clippy::result_large_err,
        reason = "the part comes back to its caller in place; boxing it would allocate"
    )]
    pub(super) fn return_handoff(&mut self, entry: usize, cpu: CpuParts) -> Result<(), CpuParts> {
        match self.entries.get_mut(entry) {
            Some(Entry::Filled(f)) if f.cpu.is_none() => {
                if f.kind == ScreenKind::Result {
                    self.result_changes += 1;
                }
                f.cpu = Some(cpu);
                Ok(())
            }
            _ => Err(cpu),
        }
    }

    #[cfg(any(test, feature = "dev-tools"))]
    fn note(&mut self, r: DestroyRecord) {
        let at = self.record.total % RECORD_LEN;
        if let Some(slot) = self.record.at.get_mut(at) {
            *slot = Some(r);
        }
        self.record.total += 1;
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub(super) fn record(&self) -> impl Iterator<Item = &DestroyRecord> {
        let total = self.record.total;
        let first = total.saturating_sub(RECORD_LEN);
        (first..total).filter_map(move |n| self.record.at.get(n % RECORD_LEN)?.as_ref())
    }

    #[cfg(any(test, feature = "dev-tools"))]
    pub(super) const fn recorded(&self) -> usize {
        self.record.total
    }
}

#[cfg(test)]
mod tests {
    use skin_model::ScreenKind;

    use super::{Array, Class, ENTRIES, Entry, Filled, Hold, Part, Retirements};

    fn fake(heavy: bool, kind: ScreenKind, class: Class, last_use: u64) -> Filled {
        Filled {
            last_use,
            charge: 10,
            ..Filled::new(Array::Fake { heavy }, kind, class)
        }
    }

    fn retire(l: &mut Retirements, hold: Hold, f: Filled) -> usize {
        let i = l.reserve(hold).unwrap();
        assert!(l.fill(i, f).is_ok());
        i
    }

    #[test]
    fn a_reservation_takes_a_free_entry_and_a_fill_needs_one() {
        let mut l = Retirements::new();
        let mut held = Vec::new();
        for _ in 0..ENTRIES {
            held.push(l.reserve(Hold::Staging(ScreenKind::Play)).unwrap());
        }
        held.sort_unstable();
        held.dedup();
        assert_eq!(held.len(), ENTRIES);
        assert_eq!(l.reserve(Hold::PoolOp), None, "past the twelfth");
        let f = fake(true, ScreenKind::Play, Class::Other, 1);
        assert!(l.fill(0, f).is_ok());
        let again = fake(true, ScreenKind::Play, Class::Other, 1);
        assert!(l.fill(0, again).is_err(), "filled twice");
        l.release(0);
        assert_eq!(l.filled(), 1, "a filled entry is not withdrawn");
        l.release(1);
        assert_eq!(l.reserve(Hold::PoolOp), Some(1));
        assert!(matches!(l.entries.get(2), Some(Entry::Reserved(_))));
    }

    #[test]
    fn a_commit_converts_the_staging_entry_and_fills_the_standing_one() {
        let mut l = Retirements::new();
        let standing = l.reserve(Hold::Standing(ScreenKind::Result)).unwrap();
        let op = l.reserve(Hold::Staging(ScreenKind::Result)).unwrap();
        let other = retire(
            &mut l,
            Hold::Staging(ScreenKind::Decision),
            fake(true, ScreenKind::Decision, Class::Other, 1),
        );
        let replaced = fake(true, ScreenKind::Result, Class::Replaced, 1);
        assert!(l.fill(standing, replaced).is_ok());
        l.rehold(op, Hold::Standing(ScreenKind::Result));
        assert_eq!(l.reserved(Hold::Standing(ScreenKind::Result)), Some(op));
        assert_eq!(l.reserved(Hold::Staging(ScreenKind::Result)), None);
        let (d, ran) = l.destroy_due(1, true);
        assert!(ran);
        assert_eq!(d.heavy.unwrap().kind, ScreenKind::Result);
        assert_eq!(l.filled(), 1);
        assert!(matches!(l.entries.get(other), Some(Entry::Filled(_))));
    }

    #[test]
    fn others_go_first_in_first_out_one_heavy_part_a_call() {
        let mut l = Retirements::new();
        let a = retire(
            &mut l,
            Hold::PoolOp,
            fake(true, ScreenKind::Selection, Class::RetiredPool, 3),
        );
        let b = retire(
            &mut l,
            Hold::Staging(ScreenKind::Play),
            fake(true, ScreenKind::Play, Class::Other, 1),
        );
        let light = retire(
            &mut l,
            Hold::Standing(ScreenKind::Result),
            fake(false, ScreenKind::Result, Class::Replaced, 1),
        );
        assert_eq!(l.charged(), 20, "a retired pool is not charged");
        assert_eq!(l.retired_pool(), 10);
        let (d, _) = l.destroy_due(2, false);
        assert_eq!((d.heavy, d.light), (None, 1), "no heavy part without leave");
        assert!(matches!(l.entries.get(light), Some(Entry::Free)));
        let (d, _) = l.destroy_due(2, true);
        assert_eq!(d.heavy.unwrap().kind, ScreenKind::Play);
        assert!(matches!(l.entries.get(b), Some(Entry::Free)));
        let (d, ran) = l.destroy_due(2, true);
        assert!(!ran && d.heavy.is_none(), "the pool is not due yet");
        let (d, _) = l.destroy_due(3, true);
        assert_eq!(d.heavy.unwrap().part, Part::Array);
        assert!(matches!(l.entries.get(a), Some(Entry::Free)));
        let x = retire(
            &mut l,
            Hold::Staging(ScreenKind::Play),
            fake(true, ScreenKind::Decision, Class::Other, 1),
        );
        let _y = retire(
            &mut l,
            Hold::Staging(ScreenKind::Play),
            fake(true, ScreenKind::Selection, Class::Other, 1),
        );
        assert_eq!(l.oldest(true), Some(x));
        let (d, _) = l.destroy_due(5, true);
        assert_eq!(d.heavy.unwrap().kind, ScreenKind::Decision);
        assert_eq!(l.filled(), 1, "one heavy part a call");
    }

    #[test]
    fn nothing_is_destroyed_or_handed_before_its_completion() {
        let mut l = Retirements::new();
        let i = retire(
            &mut l,
            Hold::Standing(ScreenKind::Result),
            Filled {
                cpu: Some(super::CpuParts::default()),
                ..fake(true, ScreenKind::Result, Class::Replaced, 7)
            },
        );
        assert!(l.pending_completion(6));
        assert!(!l.due_heavy(6));
        let (d, ran) = l.destroy_due(6, true);
        assert!(!ran && d == super::Destroyed::default());
        assert!(l.take_handoff(6).is_none());
        let changes = l.result_changes();
        let h = l.take_handoff(7).unwrap();
        assert_eq!((h.entry, h.kind), (i, ScreenKind::Result));
        assert!(l.result_changes() > changes);
        assert!(l.return_handoff(h.entry, h.cpu).is_ok());
        let (d, _) = l.destroy_due(7, true);
        assert!(d.heavy.unwrap().cpu_dropped, "dropped with its array");
        assert_eq!(l.filled(), 0);
        let record: Vec<_> = l.record().collect();
        assert_eq!(record.len(), 1);
        assert!(record.iter().all(|r| r.last_use <= r.seen));
    }

    #[test]
    fn five_places_remain_beside_every_reservation() {
        let mut l = Retirements::new();
        for kind in [
            ScreenKind::Play,
            ScreenKind::Selection,
            ScreenKind::Decision,
            ScreenKind::Result,
        ] {
            l.reserve(Hold::Standing(kind)).unwrap();
        }
        l.reserve(Hold::Staging(ScreenKind::Play)).unwrap();
        l.reserve(Hold::Staging(ScreenKind::Result)).unwrap();
        l.reserve(Hold::PoolOp).unwrap();
        let mut filled = Vec::new();
        while let Some(i) = l.reserve(Hold::Staging(ScreenKind::Decision)) {
            let mut f = fake(false, ScreenKind::Decision, Class::Other, 1);
            f.array = Array::None;
            assert!(l.fill(i, f).is_ok());
            filled.push(i);
        }
        assert_eq!(filled.len(), 5);
        let (d, ran) = l.destroy_due(1, false);
        assert!(!ran);
        assert_eq!(d.light, 5);
        assert!(
            filled
                .iter()
                .all(|&i| matches!(l.entries.get(i), Some(Entry::Free)))
        );
    }
}
