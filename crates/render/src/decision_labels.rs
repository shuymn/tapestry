#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use skin_model::{
    BitmapLines, DecisionLabels, DecisionStrings, DecisionTiming, FrameUv, GUTTER, Layout,
    MIP_LEVELS, Skin, TextImage, TextTable,
};

use crate::decl::AttemptText;
use crate::gpu::Gpu;
use crate::outline::{LineBounds, LineFit, MAX_LINE_H, MAX_LINE_W, TextNote};
use crate::renderer::RenderError;
use crate::skin_atlas::{self, AtlasTexture, UploadError};
use crate::text_upload::{self, TextScratch};

pub const DECISION_TEXT_WRITE_BUDGET: u64 = 1 << 20;

pub const LABEL_SLOTS: usize = 2;

const ROW_EMS: f32 = 2.0;

pub type Gen = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LabelRegion {
    side: u32,
    layer: u32,
}

impl LabelRegion {
    pub(crate) const fn new(side: u32, layer: u32) -> Self {
        Self { side, layer }
    }

    fn band_origin(self, band: usize) -> u32 {
        u32::try_from(band).unwrap_or(0) * (self.side / 2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LabelRow {
    pub slot: u16,
    pub em: f32,
    pub y: u32,
    pub h: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowPlan {
    target: [u32; 2],
    side: u32,
    width: u32,
    rows: Box<[LabelRow]>,
    slots: usize,
}

#[must_use]
pub fn row_height(em: f32) -> u32 {
    let v = (ROW_EMS * em).ceil();
    let v = if v.is_finite() && v > 0.0 {
        v.min(MAX_LINE_H as f32) as u32
    } else {
        0
    };
    text_upload::padded_side(v)
}

impl RowPlan {
    pub fn new(
        rows: &[(u16, f32)],
        side: u32,
        slots: usize,
        target: [u32; 2],
    ) -> Result<Self, RenderError> {
        let band = side / 2;
        let mut y = 0_u64;
        let mut out = Vec::with_capacity(rows.len());
        for &(slot, em) in rows {
            let h = row_height(em);
            out.push(LabelRow {
                slot,
                em,
                y: u32::try_from(y).unwrap_or(u32::MAX),
                h,
            });
            y += u64::from(h);
        }
        if y > u64::from(band) {
            return Err(RenderError::LabelRegion { needed: y, band });
        }
        Ok(Self {
            target,
            side,
            width: side.min(MAX_LINE_W),
            rows: out.into_boxed_slice(),
            slots,
        })
    }

    #[must_use]
    pub fn rows(&self) -> &[LabelRow] {
        &self.rows
    }

    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub const fn side(&self) -> u32 {
        self.side
    }

    #[must_use]
    pub const fn target(&self) -> [u32; 2] {
        self.target
    }

    fn row(&self, slot: u16) -> Option<&LabelRow> {
        self.rows.iter().find(|r| r.slot == slot)
    }

    fn bounds(&self, row: &LabelRow) -> LineBounds {
        let gutter = 2 * GUTTER;
        LineBounds {
            w: self.width.saturating_sub(gutter),
            h: row.h.saturating_sub(gutter),
        }
    }

    #[must_use]
    pub fn staged_bound(&self) -> u64 {
        let w = u64::from(self.width);
        self.rows
            .iter()
            .map(|r| {
                (0..MIP_LEVELS)
                    .map(|k| (w >> k) * (u64::from(r.h) >> k) * 4)
                    .sum::<u64>()
            })
            .sum()
    }

    #[must_use]
    pub fn mask_bound(&self) -> u64 {
        let tallest = self.rows.iter().map(|r| r.h).max().unwrap_or(0);
        let gutter = u64::from(2 * GUTTER);
        u64::from(self.width).saturating_sub(gutter) * u64::from(tallest).saturating_sub(gutter)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LabelKey {
    pub chart: PathBuf,
    pub revision: u64,
    pub target: [u32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoolFrom {
    Retired,
    Cancelled,
}

#[derive(Clone, Debug, Default)]
pub enum LabelState {
    #[default]
    Free,
    Filling {
        generation: Gen,
        key: LabelKey,
        epoch: u64,
        timing: DecisionTiming,
    },
    Ready {
        generation: Gen,
        key: LabelKey,
        timing: DecisionTiming,
    },
    Pinned {
        generation: Gen,
        key: LabelKey,
        timing: DecisionTiming,
        lifetime: u64,
        restoring: bool,
    },
    Cooling {
        generation: Gen,
        key: LabelKey,
        timing: DecisionTiming,
        done: Arc<AtomicBool>,
        from: CoolFrom,
    },
}

impl LabelState {
    #[must_use]
    pub const fn generation(&self) -> Option<Gen> {
        match self {
            Self::Free => None,
            Self::Filling { generation, .. }
            | Self::Ready { generation, .. }
            | Self::Pinned { generation, .. }
            | Self::Cooling { generation, .. } => Some(*generation),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Publish {
    Published,
    Stale,
    Unhealthy,
    NotFilling,
}

#[derive(Debug)]
pub struct LabelBook {
    healthy: bool,
    slots: [LabelState; LABEL_SLOTS],
    active: Option<u64>,
    target: [u32; 2],
    epoch: u64,
}

pub type Watch<'a> = &'a mut dyn FnMut() -> Arc<AtomicBool>;

impl LabelBook {
    #[must_use]
    pub fn new(target: [u32; 2]) -> Self {
        Self {
            healthy: true,
            slots: [LabelState::Free, LabelState::Free],
            active: None,
            target,
            epoch: 0,
        }
    }

    #[must_use]
    pub fn shared(target: [u32; 2]) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self::new(target)))
    }

    #[must_use]
    pub fn state(&self, slot: usize) -> Option<&LabelState> {
        self.slots.get(slot)
    }

    #[must_use]
    pub const fn healthy(&self) -> bool {
        self.healthy
    }

    #[must_use]
    pub const fn active(&self) -> Option<u64> {
        self.active
    }

    #[must_use]
    pub const fn current(&self) -> ([u32; 2], u64) {
        (self.target, self.epoch)
    }

    pub fn set_unhealthy(&mut self) {
        self.healthy = false;
    }

    #[must_use]
    pub fn holds(&self, key: &LabelKey) -> bool {
        self.slots.iter().any(|s| match s {
            LabelState::Ready { key: k, .. } | LabelState::Pinned { key: k, .. } => k == key,
            LabelState::Cooling {
                key: k,
                from: CoolFrom::Retired,
                ..
            } => k == key,
            _ => false,
        })
    }

    pub fn claim(
        &mut self,
        generation: Gen,
        key: LabelKey,
        timing: DecisionTiming,
    ) -> Option<usize> {
        let free = self
            .slots
            .iter()
            .position(|s| matches!(s, LabelState::Free));
        let slot = free.or_else(|| {
            self.slots
                .iter()
                .enumerate()
                .filter_map(|(i, s)| match s {
                    LabelState::Ready { generation, .. } => Some((i, *generation)),
                    _ => None,
                })
                .min_by_key(|&(_, g)| g)
                .map(|(i, _)| i)
        })?;
        let epoch = self.epoch;
        let s = self.slots.get_mut(slot)?;
        *s = LabelState::Filling {
            generation,
            key,
            epoch,
            timing,
        };
        Some(slot)
    }

    pub fn publish(&mut self, slot: usize, generation: Gen) -> Publish {
        let (target, epoch, healthy) = (self.target, self.epoch, self.healthy);
        let Some(s) = self.slots.get_mut(slot) else {
            return Publish::NotFilling;
        };
        let LabelState::Filling {
            generation: g,
            key,
            epoch: e,
            timing,
        } = s
        else {
            return Publish::NotFilling;
        };
        if *g != generation {
            return Publish::NotFilling;
        }
        if !healthy {
            return Publish::Unhealthy;
        }
        if key.target != target || *e != epoch {
            *s = LabelState::Free;
            return Publish::Stale;
        }
        *s = LabelState::Ready {
            generation,
            key: std::mem::replace(key, LabelKey::empty()),
            timing: *timing,
        };
        Publish::Published
    }

    pub fn cancel(&mut self, slot: usize, generation: Gen, wrote: bool, watch: Watch<'_>) -> bool {
        let Some(s) = self.slots.get_mut(slot) else {
            return false;
        };
        let LabelState::Filling {
            generation: g,
            key,
            timing,
            ..
        } = s
        else {
            return false;
        };
        if *g != generation {
            return false;
        }
        *s = if wrote {
            LabelState::Cooling {
                generation,
                key: std::mem::replace(key, LabelKey::empty()),
                timing: *timing,
                done: watch(),
                from: CoolFrom::Cancelled,
            }
        } else {
            LabelState::Free
        };
        true
    }

    pub fn pin(
        &mut self,
        chart: &Path,
        revision: u64,
        lifetime: u64,
    ) -> Option<(usize, Gen, DecisionTiming)> {
        if !self.healthy {
            return None;
        }
        let (slot, s) = self.slots.iter_mut().enumerate().find(|(_, s)| {
            matches!(s, LabelState::Ready { key, .. } if key.chart == chart && key.revision == revision)
        })?;
        let LabelState::Ready {
            generation,
            key,
            timing,
        } = s
        else {
            return None;
        };
        let (generation, timing) = (*generation, *timing);
        *s = LabelState::Pinned {
            generation,
            key: std::mem::replace(key, LabelKey::empty()),
            timing,
            lifetime,
            restoring: false,
        };
        self.active = Some(lifetime);
        Some((slot, generation, timing))
    }

    pub fn begin(&mut self, lifetime: u64) {
        self.active = Some(lifetime);
    }

    pub fn end(&mut self, lifetime: u64) {
        if self.active == Some(lifetime) {
            self.active = None;
        }
    }

    pub fn retire(
        &mut self,
        slot: usize,
        generation: Gen,
        lifetime: u64,
        watch: Watch<'_>,
    ) -> bool {
        let active = self.active;
        let Some(s) = self.slots.get_mut(slot) else {
            return false;
        };
        let LabelState::Pinned {
            generation: g,
            key,
            timing,
            lifetime: l,
            restoring,
        } = s
        else {
            return false;
        };
        if *g != generation || *l != lifetime || active == Some(lifetime) {
            return false;
        }
        let from = if *restoring {
            CoolFrom::Cancelled
        } else {
            CoolFrom::Retired
        };
        *s = LabelState::Cooling {
            generation,
            key: std::mem::replace(key, LabelKey::empty()),
            timing: *timing,
            done: watch(),
            from,
        };
        true
    }

    pub fn retire_ended(&mut self, watch: Watch<'_>) {
        for slot in 0..LABEL_SLOTS {
            if let Some(LabelState::Pinned {
                generation,
                lifetime,
                ..
            }) = self.slots.get(slot)
            {
                let (generation, lifetime) = (*generation, *lifetime);
                self.retire(slot, generation, lifetime, watch);
            }
        }
    }

    pub fn cool(&mut self) {
        let target = self.target;
        for s in &mut self.slots {
            let LabelState::Cooling {
                generation,
                key,
                timing,
                done,
                from,
            } = s
            else {
                continue;
            };
            if !done.load(Ordering::Acquire) {
                continue;
            }
            *s = if *from == CoolFrom::Retired && key.target == target {
                LabelState::Ready {
                    generation: *generation,
                    key: std::mem::replace(key, LabelKey::empty()),
                    timing: *timing,
                }
            } else {
                LabelState::Free
            };
        }
    }

    pub fn invalidate(&mut self, target: [u32; 2]) {
        self.target = target;
        for s in &mut self.slots {
            if matches!(s, LabelState::Ready { key, .. } if key.target != target) {
                *s = LabelState::Free;
            }
        }
    }

    pub fn reset(&mut self) {
        self.epoch += 1;
        let active = self.active;
        for s in &mut self.slots {
            match s {
                LabelState::Pinned {
                    restoring,
                    lifetime,
                    ..
                } if active == Some(*lifetime) => *restoring = true,
                _ => *s = LabelState::Free,
            }
        }
        self.healthy = true;
    }

    #[must_use]
    pub fn active_pin(&self) -> Option<(usize, Gen, &LabelKey)> {
        let active = self.active?;
        self.slots.iter().enumerate().find_map(|(i, s)| match s {
            LabelState::Pinned {
                generation,
                key,
                lifetime,
                ..
            } if *lifetime == active => Some((i, *generation, key)),
            _ => None,
        })
    }

    pub fn forget(&mut self, slot: usize, generation: Gen) -> bool {
        match self.slots.get_mut(slot) {
            Some(s @ LabelState::Ready { .. }) if s.generation() == Some(generation) => {
                *s = LabelState::Free;
                true
            }
            _ => false,
        }
    }

    #[must_use]
    pub fn awaits_restore(&self, slot: usize, generation: Gen) -> bool {
        matches!(
            self.slots.get(slot),
            Some(LabelState::Pinned { generation: g, restoring: true, .. }) if *g == generation
        )
    }

    pub(crate) fn restored(&mut self, slot: usize, generation: Gen, target: [u32; 2]) -> bool {
        match self.slots.get_mut(slot) {
            Some(LabelState::Pinned {
                generation: g,
                key,
                restoring,
                ..
            }) if *g == generation && *restoring => {
                key.target = target;
                *restoring = false;
                true
            }
            _ => false,
        }
    }
}

impl LabelKey {
    const fn empty() -> Self {
        Self {
            chart: PathBuf::new(),
            revision: 0,
            target: [0, 0],
        }
    }
}

pub fn lock(book: &Mutex<LabelBook>) -> MutexGuard<'_, LabelBook> {
    book.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
pub struct LabelJob {
    generation: Gen,
    key: LabelKey,
    strings: DecisionStrings,
    plan: Arc<RowPlan>,
}

impl LabelJob {
    #[must_use]
    pub fn new(
        generation: Gen,
        chart: PathBuf,
        revision: u64,
        strings: DecisionStrings,
        plan: Arc<RowPlan>,
    ) -> Self {
        let key = LabelKey {
            chart,
            revision,
            target: plan.target(),
        };
        Self {
            generation,
            key,
            strings,
            plan,
        }
    }

    #[must_use]
    pub const fn generation(&self) -> Gen {
        self.generation
    }

    #[must_use]
    pub const fn key(&self) -> &LabelKey {
        &self.key
    }
}

#[derive(Debug)]
struct StagedLine {
    slot: u16,
    y: u32,
    rect: [u32; 2],
    size: [u32; 2],
    ink: [f32; 4],
    advance: f32,
    levels: [Vec<u8>; MIP_LEVELS],
}

impl StagedLine {
    fn bytes(&self) -> u64 {
        let n: usize = self.levels.iter().map(Vec::capacity).sum();
        u64::try_from(n).unwrap_or(u64::MAX)
    }
}

#[must_use]
#[derive(Debug)]
pub struct StagedLabels {
    generation: Gen,
    ticket: u64,
    fence: Arc<AtomicU64>,
    key: LabelKey,
    timing: DecisionTiming,
    strings: DecisionStrings,
    lines: Vec<StagedLine>,
    notes: Vec<(u16, TextNote)>,
    bitmap: BitmapLines,
    slots: usize,
    side: u32,
}

impl StagedLabels {
    #[must_use]
    pub const fn generation(&self) -> Gen {
        self.generation
    }

    #[must_use]
    pub const fn key(&self) -> &LabelKey {
        &self.key
    }

    #[must_use]
    pub fn is_current(&self) -> bool {
        self.fence.load(Ordering::Acquire) == self.ticket
    }

    #[must_use]
    pub fn notes(&self) -> &[(u16, TextNote)] {
        &self.notes
    }

    pub fn line_slots(&self) -> impl Iterator<Item = u16> + '_ {
        self.lines.iter().map(|l| l.slot)
    }

    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.lines.iter().map(StagedLine::bytes).sum()
    }
}

pub(crate) fn stage_labels(
    skin: &Skin,
    producer: Option<&dyn AttemptText>,
    job: LabelJob,
    scratch: &mut LabelScratch,
    superseded: &dyn Fn() -> bool,
) -> Result<Option<StagedLabels>, RenderError> {
    let plan = &*job.plan;
    let requests = skin.decision_text_requests_for(&job.strings, job.key.target, &Layout::AUTHOR);
    let mut lines = Vec::new();
    let mut notes = Vec::new();
    if let Some(producer) = producer {
        for r in &requests {
            if superseded() {
                return Ok(None);
            }
            let Some(row) = plan.row(r.slot) else {
                continue;
            };
            match producer.layout(r, row.em, plan.bounds(row)) {
                LineFit::Fits(l) => {
                    let (rect, levels) = text_upload::line_levels(producer, &l, &mut scratch.text)
                        .map_err(RenderError::Skin)?;
                    scratch.rasterized = true;
                    let line = StagedLine {
                        slot: r.slot,
                        y: row.y,
                        rect,
                        size: l.size,
                        ink: l.ink,
                        advance: l.advance,
                        levels,
                    };
                    scratch.building.fetch_add(line.bytes(), Ordering::Relaxed);
                    lines.push(line);
                }
                LineFit::Empty => {}
                LineFit::Refused(n) => notes.push((r.slot, n)),
            }
        }
    }
    if superseded() {
        return Ok(None);
    }
    let bitmap = skin.decision_bitmap_lines(&job.strings);
    Ok(Some(StagedLabels {
        generation: job.generation,
        ticket: 0,
        fence: Arc::new(AtomicU64::new(0)),
        key: job.key,
        timing: skin.decision_timing(),
        strings: job.strings,
        lines,
        notes,
        bitmap,
        slots: skin.text_slots(),
        side: plan.side,
    }))
}

pub(crate) fn stage_bundle_labels(
    bundle: &crate::SkinBundle,
    job: LabelJob,
) -> Result<Option<StagedLabels>, RenderError> {
    let producer = bundle.text_producer().map(|p| &**p);
    stage_labels(
        bundle.skin(),
        producer,
        job,
        &mut LabelScratch::default(),
        &|| false,
    )
}

#[derive(Debug, Default)]
pub struct LabelScratch {
    text: TextScratch,
    rasterized: bool,
    building: Arc<AtomicU64>,
}

pub type LabelOutput = Result<StagedLabels, (Gen, RenderError)>;

#[derive(Debug, Default)]
struct Mailbox {
    job: Option<(u64, LabelJob)>,
    closed: bool,
    working: bool,
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct WorkerHooks {
    pub(crate) before_store: Option<Arc<dyn Fn(Gen) + Send + Sync>>,
    pub(crate) after_job: Option<Arc<dyn Fn(Gen, bool) + Send + Sync>>,
}

struct WorkerShared {
    mailbox: Mutex<Mailbox>,
    posted: Condvar,
    idle: Condvar,
    #[cfg(test)]
    quiescing: AtomicBool,
    ticket: Arc<AtomicU64>,
    output: Mutex<Option<LabelOutput>>,
    a8: AtomicU64,
    mask: AtomicU64,
    building: Arc<AtomicU64>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    hooks: WorkerHooks,
    #[cfg(test)]
    reaped: Arc<(Mutex<bool>, Condvar)>,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct LabelWorker {
    shared: Arc<WorkerShared>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for LabelWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LabelWorker")
            .field("ticket", &self.shared.ticket.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl LabelWorker {
    pub fn spawn(
        skin: Arc<Skin>,
        producer: Option<Arc<dyn AttemptText>>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> std::io::Result<Self> {
        Self::spawn_with(
            skin,
            producer,
            wake,
            #[cfg(test)]
            WorkerHooks::default(),
        )
    }

    #[cfg(test)]
    pub(crate) fn spawn_hooked(
        skin: Arc<Skin>,
        producer: Option<Arc<dyn AttemptText>>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
        hooks: WorkerHooks,
    ) -> std::io::Result<Self> {
        Self::spawn_with(skin, producer, wake, hooks)
    }

    fn spawn_with(
        skin: Arc<Skin>,
        producer: Option<Arc<dyn AttemptText>>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
        #[cfg(test)] hooks: WorkerHooks,
    ) -> std::io::Result<Self> {
        let building = Arc::new(AtomicU64::new(0));
        let shared = Arc::new(WorkerShared {
            mailbox: Mutex::new(Mailbox::default()),
            posted: Condvar::new(),
            idle: Condvar::new(),
            #[cfg(test)]
            quiescing: AtomicBool::new(false),
            ticket: Arc::new(AtomicU64::new(0)),
            output: Mutex::new(None),
            a8: AtomicU64::new(0),
            mask: AtomicU64::new(0),
            building: Arc::clone(&building),
            wake,
            #[cfg(test)]
            hooks,
            #[cfg(test)]
            reaped: Arc::new((Mutex::new(false), Condvar::new())),
        });
        let s = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("decision labels".to_owned())
            .spawn(move || {
                let mut scratch = LabelScratch {
                    building,
                    ..LabelScratch::default()
                };
                run(&s, &skin, producer.as_deref(), &mut scratch);
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn for_bundle(
        bundle: &crate::SkinBundle,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> std::io::Result<Self> {
        Self::spawn(
            Arc::clone(bundle.skin()),
            bundle.text_producer().cloned(),
            wake,
        )
    }

    fn supersede(&self) -> u64 {
        let mut output = locked(&self.shared.output);
        let ticket = self.shared.ticket.fetch_add(1, Ordering::AcqRel) + 1;
        *output = None;
        ticket
    }

    fn place(&self, ticket: u64, job: LabelJob) {
        locked(&self.shared.mailbox).job = Some((ticket, job));
        self.shared.posted.notify_one();
    }

    #[cfg(test)]
    pub(crate) fn post_unreconciled(&self, job: LabelJob) {
        let ticket = self.supersede();
        self.place(ticket, job);
    }

    fn cancel(&self) {
        self.supersede();
        locked(&self.shared.mailbox).job = None;
    }

    pub fn quiesce(&self) {
        self.cancel();
        let mut m = locked(&self.shared.mailbox);
        #[cfg(test)]
        self.shared.quiescing.store(m.working, Ordering::Release);
        while m.working {
            m = self
                .shared
                .idle
                .wait(m)
                .unwrap_or_else(PoisonError::into_inner);
        }
        #[cfg(test)]
        self.shared.quiescing.store(false, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn quiescing(&self) -> bool {
        self.shared.quiescing.load(Ordering::Acquire)
    }

    pub fn restage(
        &self,
        bundle: &crate::SkinBundle,
        job: LabelJob,
    ) -> Result<Option<StagedLabels>, RenderError> {
        self.quiesce();
        stage_bundle_labels(bundle, job)
    }

    #[must_use]
    pub fn take(&self) -> Option<LabelOutput> {
        locked(&self.shared.output).take()
    }

    #[cfg(test)]
    pub(crate) fn output_generation(&self) -> Option<Gen> {
        locked(&self.shared.output).as_ref().map(|o| match o {
            Ok(s) => s.generation,
            Err((g, _)) => *g,
        })
    }

    #[cfg(test)]
    pub(crate) fn reaped(&self) -> Arc<(Mutex<bool>, Condvar)> {
        Arc::clone(&self.shared.reaped)
    }

    #[must_use]
    pub fn bytes(&self) -> (u64, u64) {
        let output = locked(&self.shared.output)
            .as_ref()
            .and_then(|o| o.as_ref().ok())
            .map_or(0, StagedLabels::bytes);
        let staged = output.saturating_add(self.shared.building.load(Ordering::Relaxed));
        let mask = self
            .shared
            .a8
            .load(Ordering::Relaxed)
            .saturating_add(self.shared.mask.load(Ordering::Relaxed));
        (staged, mask)
    }
}

impl Drop for LabelWorker {
    fn drop(&mut self) {
        self.supersede();
        locked(&self.shared.mailbox).closed = true;
        self.shared.posted.notify_one();
        let Some(t) = self.thread.take() else {
            return;
        };
        #[cfg(test)]
        let reaped = Arc::clone(&self.shared.reaped);
        let _ = std::thread::Builder::new()
            .name("decision labels join".to_owned())
            .spawn(move || {
                let _ = t.join();
                #[cfg(test)]
                {
                    *locked(&reaped.0) = true;
                    reaped.1.notify_all();
                }
            });
    }
}

fn run(
    s: &WorkerShared,
    skin: &Skin,
    producer: Option<&dyn AttemptText>,
    scratch: &mut LabelScratch,
) {
    loop {
        let (ticket, job) = {
            let mut m = locked(&s.mailbox);
            loop {
                if m.closed {
                    return;
                }
                if let Some(job) = m.job.take() {
                    m.working = true;
                    break job;
                }
                m = s.posted.wait(m).unwrap_or_else(PoisonError::into_inner);
            }
        };
        #[cfg(test)]
        let generation = job.generation;
        let stored = stage_one(s, skin, producer, scratch, ticket, job);
        locked(&s.mailbox).working = false;
        s.idle.notify_all();
        #[cfg(test)]
        if let Some(hook) = &s.hooks.after_job {
            hook(generation, stored);
        }
        if stored && let Some(wake) = &s.wake {
            wake();
        }
    }
}

fn stage_one(
    s: &WorkerShared,
    skin: &Skin,
    producer: Option<&dyn AttemptText>,
    scratch: &mut LabelScratch,
    ticket: u64,
    job: LabelJob,
) -> bool {
    let generation = job.generation;
    let mask = job.plan.mask_bound();
    let superseded = || s.ticket.load(Ordering::Acquire) != ticket;
    let out = stage_labels(skin, producer, job, scratch, &superseded);
    scratch.building.store(0, Ordering::Relaxed);
    s.a8.store(text_upload::a8_bytes(&scratch.text), Ordering::Relaxed);
    if scratch.rasterized {
        s.mask.store(mask, Ordering::Relaxed);
    }
    let out = match out {
        Ok(Some(mut staged)) => {
            staged.ticket = ticket;
            staged.fence = Arc::clone(&s.ticket);
            Ok(staged)
        }
        Ok(None) => return false,
        Err(e) => Err((generation, e)),
    };
    #[cfg(test)]
    if let Some(hook) = &s.hooks.before_store {
        hook(generation);
    }
    let mut output = locked(&s.output);
    if superseded() {
        return false;
    }
    *output = Some(out);
    true
}

#[derive(Debug)]
pub struct LabelContent {
    strings: DecisionStrings,
    table: TextTable,
    bitmap: BitmapLines,
}

impl LabelContent {
    #[must_use]
    pub const fn strings(&self) -> &DecisionStrings {
        &self.strings
    }

    #[must_use]
    pub const fn table(&self) -> &TextTable {
        &self.table
    }

    fn bytes(&self) -> u64 {
        let table = self.table.len() * size_of::<Option<TextImage>>();
        let n = self.strings.heap_bytes() + table + self.bitmap.heap_bytes();
        u64::try_from(n).unwrap_or(u64::MAX)
    }
}

#[derive(Debug)]
enum Held {
    Drawable(LabelContent),
    Restoring(DecisionStrings),
}

impl Held {
    fn bytes(&self) -> u64 {
        match self {
            Self::Drawable(c) => c.bytes(),
            Self::Restoring(s) => u64::try_from(s.heap_bytes()).unwrap_or(u64::MAX),
        }
    }
}

#[derive(Debug, Default)]
pub struct FillProgress {
    pub rows_written: usize,
    pub scope_error: Option<wgpu::Error>,
    pub done: Option<Arc<AtomicBool>>,
    pub upload: u64,
    pub wrote: bool,
    pub complete: bool,
}

#[derive(Debug, Default)]
struct Cursor {
    line: usize,
    level: usize,
    row: u32,
}

#[derive(Debug)]
struct Fill {
    slot: usize,
    staged: StagedLabels,
    cursor: Cursor,
    progress: FillProgress,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LabelStep {
    Written,
    Submitted,
    Watched,
    CompletionSeen,
    LostChecked,
    Published,
    Stale,
    Refused,
}

#[derive(Debug)]
pub struct LabelStore {
    book: Arc<Mutex<LabelBook>>,
    contents: [Option<(Gen, Held)>; LABEL_SLOTS],
    fill: Option<Fill>,
    waiting: Option<StagedLabels>,
    #[cfg(test)]
    pub(crate) steps: Vec<LabelStep>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecisionMemory {
    pub labels: u64,
    pub staged: u64,
    pub text_mask: u64,
    pub upload: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillStep {
    Idle,
    Wrote,
    Complete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settled {
    Pending,
    Published { slot: usize, generation: Gen },
    Stale,
    Unhealthy,
}

impl LabelStore {
    #[must_use]
    pub fn new(book: Arc<Mutex<LabelBook>>) -> Self {
        Self {
            book,
            contents: [None, None],
            fill: None,
            waiting: None,
            #[cfg(test)]
            steps: Vec::new(),
        }
    }

    #[must_use]
    pub const fn book(&self) -> &Arc<Mutex<LabelBook>> {
        &self.book
    }

    pub fn offer(&mut self, staged: StagedLabels) {
        self.waiting = Some(staged);
    }

    pub fn reset(&mut self) {
        self.fill = None;
        self.waiting = None;
        for c in self.contents.iter_mut().flatten() {
            if let Held::Drawable(content) = &mut c.1 {
                c.1 = Held::Restoring(std::mem::take(&mut content.strings));
            }
        }
    }

    #[must_use]
    pub fn restore_strings(&self, slot: usize, generation: Gen) -> Option<&DecisionStrings> {
        match self.contents.get(slot) {
            Some(Some((g, Held::Restoring(s)))) if *g == generation => Some(s),
            _ => None,
        }
    }

    #[must_use]
    pub fn strings(&self, slot: usize, generation: Gen) -> Option<&DecisionStrings> {
        match self.contents.get(slot) {
            Some(Some((g, Held::Drawable(c)))) if *g == generation => Some(&c.strings),
            Some(Some((g, Held::Restoring(s)))) if *g == generation => Some(s),
            _ => None,
        }
    }

    pub fn post(&mut self, worker: &LabelWorker, job: LabelJob, watch: Watch<'_>) {
        let ticket = worker.supersede();
        self.reconcile(watch);
        worker.place(ticket, job);
    }

    pub fn cancel(&mut self, worker: &LabelWorker, watch: Watch<'_>) {
        worker.cancel();
        self.reconcile(watch);
    }

    fn reconcile(&mut self, watch: Watch<'_>) {
        if self.waiting.as_ref().is_some_and(|w| !w.is_current()) {
            self.waiting = None;
        }
        if self.fill.as_ref().is_some_and(|f| !f.staged.is_current())
            && let Some(f) = self.fill.take()
        {
            lock(&self.book).cancel(f.slot, f.staged.generation, f.progress.wrote, watch);
        }
    }

    #[must_use]
    pub fn waiting(&self) -> Option<Gen> {
        self.waiting.as_ref().map(|w| w.generation)
    }

    #[must_use]
    pub fn filling(&self) -> Option<(usize, Gen)> {
        self.fill.as_ref().map(|f| (f.slot, f.staged.generation))
    }

    #[must_use]
    pub fn progress(&self) -> Option<&FillProgress> {
        self.fill.as_ref().map(|f| &f.progress)
    }

    #[cfg(test)]
    pub(crate) fn progress_mut(&mut self) -> Option<&mut FillProgress> {
        self.fill.as_mut().map(|f| &mut f.progress)
    }

    pub fn claim(&mut self) -> Option<usize> {
        if self.fill.is_some() {
            return None;
        }
        if self.waiting.as_ref().is_some_and(|w| !w.is_current()) {
            self.waiting = None;
        }
        let w = self.waiting.as_ref()?;
        let slot = lock(&self.book).claim(w.generation, w.key.clone(), w.timing)?;
        let staged = self.waiting.take()?;
        if let Some(c) = self.contents.get_mut(slot) {
            *c = None;
        }
        let complete = staged.lines.is_empty();
        self.fill = Some(Fill {
            slot,
            staged,
            cursor: Cursor::default(),
            progress: FillProgress {
                complete,
                ..FillProgress::default()
            },
        });
        Some(slot)
    }

    #[must_use]
    pub fn content(&self, slot: usize, generation: Gen) -> Option<DecisionLabels<'_>> {
        match self.contents.get(slot) {
            Some(Some((g, Held::Drawable(c)))) if *g == generation => Some(DecisionLabels {
                text: &c.table,
                bitmap: &c.bitmap,
            }),
            _ => None,
        }
    }

    #[must_use]
    pub fn content_of(&self, slot: usize, generation: Gen) -> Option<&LabelContent> {
        match self.contents.get(slot) {
            Some(Some((g, Held::Drawable(c)))) if *g == generation => Some(c),
            _ => None,
        }
    }

    pub fn prune(&mut self) {
        let book = lock(&self.book);
        for (i, c) in self.contents.iter_mut().enumerate() {
            let keep = matches!(c, Some((g, _)) if book.state(i).and_then(LabelState::generation) == Some(*g));
            if !keep {
                *c = None;
            }
        }
    }

    #[must_use]
    pub fn memory(&self, worker: Option<&LabelWorker>) -> DecisionMemory {
        let (working, mask) = worker.map_or((0, 0), LabelWorker::bytes);
        let labels = self.contents.iter().flatten().map(|(_, c)| c.bytes()).sum();
        let staged = working
            .saturating_add(self.waiting.as_ref().map_or(0, StagedLabels::bytes))
            .saturating_add(self.fill.as_ref().map_or(0, |f| f.staged.bytes()));
        DecisionMemory {
            labels,
            staged,
            text_mask: mask,
            upload: self.fill.as_ref().map_or(0, |f| f.progress.upload),
        }
    }
}

pub(crate) struct LabelTarget<'a> {
    pub(crate) gpu: &'a Gpu,
    pub(crate) atlas: &'a AtlasTexture,
    pub(crate) region: Option<LabelRegion>,
    #[cfg(test)]
    pub(crate) after_submit: Option<fn(&Gpu)>,
    #[cfg(test)]
    pub(crate) in_scope: Option<fn(&Gpu)>,
    #[cfg(test)]
    pub(crate) scope_pairs: &'a std::cell::Cell<usize>,
}

fn scoped<T>(t: &LabelTarget<'_>, work: impl FnOnce() -> T) -> (T, Option<wgpu::Error>) {
    #[cfg(test)]
    t.scope_pairs.set(t.scope_pairs.get() + 1);
    skin_atlas::scoped(t.gpu.device(), work)
}

pub(crate) fn watch(gpu: &Gpu) -> Arc<AtomicBool> {
    gpu.submit([]);
    let done = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&done);
    gpu.queue()
        .on_submitted_work_done(move || flag.store(true, Ordering::Release));
    done
}

pub(crate) fn write_rows(t: &LabelTarget<'_>, store: &mut LabelStore) -> FillStep {
    let Some(fill) = store.fill.as_mut() else {
        return FillStep::Idle;
    };
    if fill.progress.complete {
        return FillStep::Complete;
    }
    let (Some(region), Some(layer)) = (t.region, t.atlas.text_layer()) else {
        fill.progress.complete = true;
        return FillStep::Complete;
    };
    let origin = region.band_origin(fill.slot);
    let texture = t.atlas.texture();
    let mut bytes = 0_u64;
    let mut submitted = false;
    let failed = fill.progress.scope_error.is_some();
    let ((), refused) = scoped(t, || {
        let c = &mut fill.cursor;
        while let Some(line) = fill.staged.lines.get_mut(c.line).filter(|_| !failed) {
            let Some(level) = line.levels.get(c.level) else {
                line.levels = Default::default();
                fill.progress.rows_written += 1;
                *c = Cursor {
                    line: c.line + 1,
                    ..Cursor::default()
                };
                continue;
            };
            let k = c.level;
            let [w, h] = line.rect.map(|v| v >> k);
            let row = text_upload::padded(w);
            let room = (DECISION_TEXT_WRITE_BUDGET - bytes) / row.max(1);
            if room == 0 && bytes > 0 {
                break;
            }
            let n = u32::try_from(room.max(1))
                .unwrap_or(u32::MAX)
                .min(h - c.row);
            let stride = usize::try_from(w).unwrap_or(0) * 4;
            let from = usize::try_from(c.row).unwrap_or(0) * stride;
            let to = from + usize::try_from(n).unwrap_or(0) * stride;
            if let Some(data) = level.get(from..to) {
                let y = ((origin + line.y) >> k) + c.row;
                crate::upload::write_unpaced(
                    t.gpu,
                    &crate::upload::Band {
                        texture,
                        layer,
                        level: u32::try_from(k).unwrap_or(0),
                        origin: [0, y],
                        size: [w, n],
                        bytes: data,
                    },
                );
                t.atlas.mark(t.gpu.queued_use());
                fill.progress.wrote = true;
                bytes += row * u64::from(n);
            }
            c.row += n;
            if c.row >= h {
                c.level += 1;
                c.row = 0;
            }
        }
        #[cfg(test)]
        if let Some(f) = t.in_scope {
            f(t.gpu);
        }
        if failed || fill.cursor.line >= fill.staged.lines.len() {
            fill.progress.complete = true;
            for l in &mut fill.staged.lines {
                l.levels = Default::default();
            }
            if fill.progress.wrote {
                t.gpu.submit([]);
                submitted = true;
            }
        }
    });
    fill.progress.upload = bytes;
    if let Some(e) = refused {
        fill.progress.scope_error.get_or_insert(e);
    }
    #[cfg(test)]
    if bytes > 0 {
        store.steps.push(LabelStep::Written);
    }
    if !fill.progress.complete {
        return FillStep::Wrote;
    }
    if submitted {
        #[cfg(test)]
        {
            store.steps.push(LabelStep::Submitted);
            if let Some(f) = t.after_submit {
                f(t.gpu);
            }
        }
        let done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&done);
        t.gpu
            .queue()
            .on_submitted_work_done(move || flag.store(true, Ordering::Release));
        fill.progress.done = Some(done);
        #[cfg(test)]
        store.steps.push(LabelStep::Watched);
    }
    FillStep::Complete
}

pub(crate) fn settle(t: &LabelTarget<'_>, store: &mut LabelStore) -> Result<Settled, RenderError> {
    t.gpu
        .device()
        .poll(wgpu::PollType::Poll)
        .map_err(RenderError::Poll)?;
    let seen = store.fill.as_ref().is_some_and(|f| {
        f.progress.complete
            && f.progress
                .done
                .as_ref()
                .is_none_or(|d| d.load(Ordering::Acquire))
    });
    #[cfg(test)]
    if seen {
        store.steps.push(LabelStep::CompletionSeen);
    }
    let lost = t.gpu.lost();
    #[cfg(test)]
    store.steps.push(LabelStep::LostChecked);
    if lost {
        store.fill = None;
        lock(&store.book).set_unhealthy();
        return Err(RenderError::DeviceLost);
    }
    store.reconcile(&mut || watch(t.gpu));
    lock(&store.book).cool();
    if !seen {
        return Ok(Settled::Pending);
    }
    let Some(fill) = store.fill.take() else {
        return Ok(Settled::Pending);
    };
    let (slot, generation) = (fill.slot, fill.staged.generation);
    let refused = refusal(fill.progress.scope_error, t.region, &fill.staged);
    if let Some(e) = refused {
        lock(&store.book).cancel(slot, generation, false, &mut || {
            Arc::new(AtomicBool::new(true))
        });
        #[cfg(test)]
        store.steps.push(LabelStep::Refused);
        return Err(e);
    }
    let content = install(t.region, slot, fill.staged);
    let published = lock(&store.book).publish(slot, generation);
    match published {
        Publish::Published => {
            if let Some(c) = store.contents.get_mut(slot) {
                *c = Some((generation, Held::Drawable(content)));
            }
            #[cfg(test)]
            store.steps.push(LabelStep::Published);
            Ok(Settled::Published { slot, generation })
        }
        Publish::Stale | Publish::NotFilling => {
            #[cfg(test)]
            store.steps.push(LabelStep::Stale);
            Ok(Settled::Stale)
        }
        Publish::Unhealthy => Ok(Settled::Unhealthy),
    }
}

fn refusal(
    scope_error: Option<wgpu::Error>,
    region: Option<LabelRegion>,
    staged: &StagedLabels,
) -> Option<RenderError> {
    match (scope_error, region) {
        (Some(e), _) => Some(RenderError::Atlas(UploadError::Device(e))),
        (None, None) if !staged.lines.is_empty() => {
            Some(RenderError::Atlas(UploadError::Side { side: 0, max: 0 }))
        }
        (None, _) => None,
    }
}

pub(crate) fn restore_pinned(
    t: &LabelTarget<'_>,
    store: &mut LabelStore,
    slot: usize,
    staged: StagedLabels,
) -> Result<bool, RenderError> {
    let (generation, target) = (staged.generation, staged.key.target);
    if store.restore_strings(slot, generation).is_none()
        || !lock(&store.book).awaits_restore(slot, generation)
    {
        return Ok(false);
    }
    store.waiting = None;
    let complete = staged.lines.is_empty();
    store.fill = Some(Fill {
        slot,
        staged,
        cursor: Cursor::default(),
        progress: FillProgress {
            complete,
            ..FillProgress::default()
        },
    });
    while write_rows(t, store) == FillStep::Wrote {}
    let Some(fill) = store.fill.take() else {
        return Ok(false);
    };
    t.gpu
        .device()
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(RenderError::Poll)?;
    if t.gpu.lost() {
        lock(&store.book).set_unhealthy();
        return Err(RenderError::DeviceLost);
    }
    if let Some(e) = refusal(fill.progress.scope_error, t.region, &fill.staged) {
        return Err(e);
    }
    let content = install(t.region, slot, fill.staged);
    if let Some(c) = store.contents.get_mut(slot) {
        *c = Some((generation, Held::Drawable(content)));
    }
    lock(&store.book).restored(slot, generation, target);
    Ok(true)
}

fn install(region: Option<LabelRegion>, slot: usize, staged: StagedLabels) -> LabelContent {
    let mut table = vec![None; staged.slots];
    if let Some(region) = region {
        let side = staged.side.max(1) as f32;
        let origin = region.band_origin(slot);
        let layer = u16::try_from(region.layer).unwrap_or(0);
        for l in &staged.lines {
            let [w, h] = l.size;
            let (x, y) = (GUTTER, origin + l.y + GUTTER);
            let uv = FrameUv {
                uv: [x, y, x + w, y + h].map(|v| v as f32 / side),
                layer,
            };
            if let Some(s) = table.get_mut(usize::from(l.slot)) {
                *s = TextImage::new(uv, l.ink, l.advance);
            }
        }
    }
    LabelContent {
        strings: staged.strings,
        table: TextTable::new(table),
        bitmap: staged.bitmap,
    }
}

#[cfg(test)]
mod tests {

    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Barrier, Mutex};

    use skin_model::DecisionTiming;

    use super::{CoolFrom, LabelBook, LabelKey, LabelState, Publish, lock};

    const T: [u32; 2] = [1_920, 1_080];

    fn key(chart: &str) -> LabelKey {
        LabelKey {
            chart: chart.into(),
            revision: 1,
            target: T,
        }
    }

    fn timing() -> DecisionTiming {
        DecisionTiming::default()
    }

    #[derive(Default)]
    struct Flags(Vec<Arc<AtomicBool>>);

    impl Flags {
        fn watch(&mut self) -> Arc<AtomicBool> {
            let f = Arc::new(AtomicBool::new(false));
            self.0.push(Arc::clone(&f));
            f
        }

        fn fire(&self, i: usize) {
            self.0[i].store(true, Ordering::Release);
        }
    }

    fn ready(book: &mut LabelBook, generation: u64, chart: &str) -> usize {
        let slot = book.claim(generation, key(chart), timing()).unwrap();
        assert_eq!(book.publish(slot, generation), Publish::Published);
        slot
    }

    fn is_ready(book: &LabelBook, slot: usize, generation: u64) -> bool {
        matches!(book.state(slot), Some(LabelState::Ready { generation: g, .. }) if *g == generation)
    }

    fn is_pinned(book: &LabelBook, slot: usize, generation: u64, l: u64) -> bool {
        matches!(book.state(slot), Some(LabelState::Pinned { generation: g, lifetime, .. }) if *g == generation && *lifetime == l)
    }

    fn is_free(book: &LabelBook, slot: usize) -> bool {
        matches!(book.state(slot), Some(LabelState::Free))
    }

    fn is_cooling(book: &LabelBook, slot: usize, from: CoolFrom) -> bool {
        matches!(book.state(slot), Some(LabelState::Cooling { from: f, .. }) if *f == from)
    }

    #[test]
    fn pin_and_claim_exclude_each_other() {
        let setup = |flags: &mut Flags| {
            let mut b = LabelBook::new(T);
            let a = ready(&mut b, 1, "a");
            let other = b.claim(2, key("b"), timing()).unwrap();
            assert_ne!(a, other);
            assert!(b.cancel(other, 2, true, &mut || flags.watch()));
            (b, a)
        };
        let mut flags = Flags::default();
        let (mut b, a) = setup(&mut flags);
        assert_eq!(b.pin(Path::new("a"), 1, 7).map(|p| p.0), Some(a));
        assert_eq!(b.claim(3, key("c"), timing()), None);
        assert!(is_pinned(&b, a, 1, 7));
        let (mut b, a) = setup(&mut flags);
        assert_eq!(b.claim(3, key("c"), timing()), Some(a));
        assert_eq!(b.pin(Path::new("a"), 1, 7), None);
        for _ in 0..64 {
            let (b, _) = setup(&mut flags);
            let book = Arc::new(Mutex::new(b));
            let gate = Arc::new(Barrier::new(2));
            let (pb, pg) = (Arc::clone(&book), Arc::clone(&gate));
            let pinner = std::thread::spawn(move || {
                pg.wait();
                lock(&pb).pin(Path::new("a"), 1, 7).is_some()
            });
            gate.wait();
            let claimed = lock(&book).claim(3, key("c"), timing()).is_some();
            let pinned = pinner.join().unwrap();
            assert!(claimed ^ pinned, "claimed {claimed}, pinned {pinned}");
        }
    }

    #[test]
    fn stale_retire_leaves_a_newer_pin() {
        let mut flags = Flags::default();
        let mut b = LabelBook::new(T);
        let s = ready(&mut b, 1, "a");
        b.pin(Path::new("a"), 1, 1).unwrap();
        b.end(1);
        assert!(b.retire(s, 1, 1, &mut || flags.watch()));
        flags.fire(0);
        b.cool();
        assert!(is_ready(&b, s, 1));
        b.pin(Path::new("a"), 1, 2).unwrap();
        assert!(!b.retire(s, 1, 1, &mut || flags.watch()));
        assert!(is_pinned(&b, s, 1, 2));
        b.end(2);
        assert!(!b.retire(s, 9, 2, &mut || flags.watch()));
        assert!(is_pinned(&b, s, 1, 2));
    }

    #[test]
    fn new_generation_completes_while_another_is_pinned() {
        let mut b = LabelBook::new(T);
        let a = ready(&mut b, 1, "a");
        b.pin(Path::new("a"), 1, 1).unwrap();
        let s = b.claim(2, key("b"), timing()).unwrap();
        assert_ne!(s, a);
        assert_eq!(b.publish(s, 2), Publish::Published);
        assert!(is_pinned(&b, a, 1, 1));
        assert!(is_ready(&b, s, 2));
    }

    #[test]
    fn cursor_rests_on_three_charts_keeps_preparing() {
        let mut b = LabelBook::new(T);
        let a = ready(&mut b, 1, "a");
        let bb = ready(&mut b, 2, "b");
        assert_eq!(b.claim(3, key("c"), timing()), Some(a));
        assert_eq!(b.publish(a, 3), Publish::Published);
        assert!(is_ready(&b, bb, 2));
        assert!(b.holds(&key("c")) && b.holds(&key("b")) && !b.holds(&key("a")));
    }

    #[test]
    fn superseded_after_a_partial_write_cools_then_frees() {
        let mut flags = Flags::default();
        let mut b = LabelBook::new(T);
        let s = b.claim(1, key("a"), timing()).unwrap();
        assert!(b.cancel(s, 1, true, &mut || flags.watch()));
        assert!(is_cooling(&b, s, CoolFrom::Cancelled));
        b.cool();
        assert!(is_cooling(&b, s, CoolFrom::Cancelled));
        let other = b.claim(2, key("b"), timing()).unwrap();
        assert_ne!(other, s);
        flags.fire(0);
        b.cool();
        assert!(is_free(&b, s));
        assert!(b.cancel(other, 2, false, &mut || flags.watch()));
        assert!(is_free(&b, other));
        assert_eq!(flags.0.len(), 1);
    }

    #[test]
    fn cancelled_slot_never_publishes_when_its_key_returns() {
        let mut flags = Flags::default();
        let mut b = LabelBook::new(T);
        let s = b.claim(1, key("a"), timing()).unwrap();
        assert!(b.cancel(s, 1, true, &mut || flags.watch()));
        let other = b.claim(2, key("b"), timing()).unwrap();
        assert!(b.cancel(other, 2, false, &mut || flags.watch()));
        assert!(!b.holds(&key("a")));
        flags.fire(0);
        b.cool();
        assert!(is_free(&b, s));
        assert!(!b.holds(&key("a")));
        assert_eq!(b.pin(Path::new("a"), 1, 1), None);
    }

    #[test]
    fn fresh_pin_not_retired_before_its_mirror() {
        let mut flags = Flags::default();
        let mut b = LabelBook::new(T);
        let s = ready(&mut b, 1, "a");
        b.pin(Path::new("a"), 1, 5).unwrap();
        assert_eq!(b.active(), Some(5));
        b.retire_ended(&mut || flags.watch());
        assert!(is_pinned(&b, s, 1, 5));
        assert!(flags.0.is_empty());
        b.end(5);
        b.retire_ended(&mut || flags.watch());
        assert!(is_cooling(&b, s, CoolFrom::Retired));
    }

    #[test]
    fn retired_slot_waits_for_its_last_draw() {
        let mut flags = Flags::default();
        let mut b = LabelBook::new(T);
        let s = ready(&mut b, 1, "a");
        b.pin(Path::new("a"), 1, 1).unwrap();
        b.end(1);
        b.retire_ended(&mut || flags.watch());
        b.invalidate([1_280, 720]);
        assert!(is_cooling(&b, s, CoolFrom::Retired));
        let other = b.claim(2, key("b"), timing()).unwrap();
        assert_ne!(other, s);
        assert_eq!(b.claim(3, key("c"), timing()), None);
        assert!(is_cooling(&b, s, CoolFrom::Retired));
        flags.fire(0);
        b.cool();
        assert!(is_free(&b, s));
    }

    #[test]
    fn retired_slot_is_ready_again_at_its_flag() {
        let mut flags = Flags::default();
        let mut b = LabelBook::new(T);
        let s = ready(&mut b, 1, "a");
        b.pin(Path::new("a"), 1, 1).unwrap();
        b.end(1);
        b.retire_ended(&mut || flags.watch());
        assert!(b.holds(&key("a")));
        b.cool();
        assert!(is_cooling(&b, s, CoolFrom::Retired));
        flags.fire(0);
        b.cool();
        assert!(is_ready(&b, s, 1));
        assert_eq!(b.pin(Path::new("a"), 1, 2).map(|p| p.0), Some(s));
    }

    #[test]
    fn pin_refused_while_unhealthy() {
        let mut b = LabelBook::new(T);
        let s = ready(&mut b, 1, "a");
        b.set_unhealthy();
        assert_eq!(b.pin(Path::new("a"), 1, 1), None);
        assert_eq!(b.active(), None);
        assert!(is_ready(&b, s, 1));
        b.reset();
        assert!(is_free(&b, s));
    }

    #[test]
    fn restoring_pin_never_ready_again_before_its_restore() {
        let mut flags = Flags::default();
        let mut b = LabelBook::new(T);
        let s = ready(&mut b, 1, "a");
        b.pin(Path::new("a"), 1, 1).unwrap();
        assert!(!b.awaits_restore(s, 1));
        b.reset();
        assert!(b.awaits_restore(s, 1));
        assert!(!b.awaits_restore(s, 2));
        b.end(1);
        b.retire_ended(&mut || flags.watch());
        assert!(is_cooling(&b, s, CoolFrom::Cancelled));
        flags.fire(0);
        b.cool();
        assert!(is_free(&b, s));
        assert_eq!(b.pin(Path::new("a"), 1, 2), None);
        let s = ready(&mut b, 2, "a");
        b.pin(Path::new("a"), 1, 3).unwrap();
        b.reset();
        assert!(b.restored(s, 2, T));
        assert!(!b.awaits_restore(s, 2));
        assert!(!b.restored(s, 2, T));
        b.end(3);
        b.retire_ended(&mut || flags.watch());
        flags.fire(1);
        b.cool();
        assert!(is_ready(&b, s, 2));
    }

    #[test]
    fn reset_keeps_only_the_active_lifetimes_pin() {
        let mut b = LabelBook::new(T);
        let a = ready(&mut b, 1, "a");
        let x = ready(&mut b, 2, "b");
        b.pin(Path::new("a"), 1, 1).unwrap();
        b.end(1);
        b.pin(Path::new("b"), 1, 2).unwrap();
        b.reset();
        assert!(is_free(&b, a), "the ended lifetime's pin kept: {b:?}");
        assert!(b.awaits_restore(x, 2));
        assert_eq!(b.active_pin().map(|(s, g, _)| (s, g)), Some((x, 2)));
        b.end(2);
        assert_eq!(b.active_pin().map(|(s, g, _)| (s, g)), None);
    }

    #[test]
    fn row_formula_at_its_edges() {
        use super::{RowPlan, row_height};
        use crate::renderer::RenderError;
        assert_eq!(row_height(18.0), 56);
        assert_eq!(row_height(20.0), 56);
        assert_eq!(row_height(20.01), 64);
        assert_eq!(row_height(16.0), 48);
        assert_eq!(row_height(16.1), 56);
        assert_eq!(row_height(512.0), 1_040);
        assert_eq!(row_height(512.5), 1_040);
        assert_eq!(row_height(4_000.0), 1_040);
        assert_eq!(row_height(0.0), 16);
        assert_eq!(row_height(-3.0), 16);
        assert_eq!(row_height(f32::NAN), 16);

        let plan = RowPlan::new(&[(3, 18.0), (5, 24.0), (9, 20.01)], 2_048, 12, T).unwrap();
        let rows: Vec<_> = plan.rows().iter().map(|r| (r.slot, r.y, r.h)).collect();
        assert_eq!(rows, [(3, 0, 56), (5, 56, 64), (9, 120, 64)]);
        assert_eq!(plan.width(), 2_048);
        let b = plan.bounds(&plan.rows()[1]);
        assert_eq!((b.w, b.h), (2_032, 48));
        let wide = RowPlan::new(&[(0, 18.0)], 8_192, 1, T).unwrap();
        assert_eq!(wide.width(), 4_096);
        assert_eq!(wide.bounds(&wide.rows()[0]).w, 4_080);
        assert!(RowPlan::new(&[(0, 600.0)], 2_080, 1, T).is_ok());
        let e = RowPlan::new(&[(0, 600.0), (1, 0.0)], 2_080, 2, T).unwrap_err();
        assert!(
            matches!(
                e,
                RenderError::LabelRegion {
                    needed: 1_056,
                    band: 1_040
                }
            ),
            "{e:?}"
        );
    }

    #[test]
    fn stale_key_never_publishes() {
        let mut b = LabelBook::new(T);
        let s = b.claim(1, key("a"), timing()).unwrap();
        b.invalidate([1_280, 720]);
        assert_eq!(b.publish(s, 1), Publish::Stale);
        assert!(is_free(&b, s));
        b.invalidate(T);
        let p = ready(&mut b, 2, "p");
        b.pin(Path::new("p"), 1, 9).unwrap();
        let s = b.claim(3, key("a"), timing()).unwrap();
        b.reset();
        assert_eq!(b.publish(s, 3), Publish::NotFilling);
        assert!(is_free(&b, s));
        assert!(is_pinned(&b, p, 2, 9));
        let s = b.claim(4, key("a"), timing()).unwrap();
        let (_, epoch) = b.current();
        assert_eq!(epoch, 1);
        b.reset();
        assert!(is_free(&b, s));
    }

    #[test]
    fn restored_pin_keys_the_target_it_was_restored_at() {
        const U: [u32; 2] = [1_280, 720];
        let mut b = LabelBook::new(T);
        let s = ready(&mut b, 1, "a");
        b.pin(Path::new("a"), 1, 7).unwrap();
        b.reset();
        b.invalidate(U);
        assert!(b.restored(s, 1, U));
        assert!(is_pinned(&b, s, 1, 7));
        assert!(b.holds(&LabelKey {
            target: U,
            ..key("a")
        }));
        b.invalidate(T);
        assert!(!b.holds(&key("a")), "T's labels are prepared afresh");
        b.end(7);
        b.retire_ended(&mut || Arc::new(AtomicBool::new(true)));
        b.cool();
        assert!(is_free(&b, s));
        assert_eq!(b.pin(Path::new("a"), 1, 8), None);
    }
}
