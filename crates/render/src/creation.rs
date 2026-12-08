#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;

use bms_model::{Deadline, TimeUs};
use skin_model::{PackedPages, ScreenKind};

use super::retire::{Array, Class, Filled};
use super::{PagesStep, RenderError, Renderer};
use crate::decl::{SkinBundle, page_levels};
use crate::residency::{
    self, CREATE_BOUND, Completion, Native, NativeCreate, Path, Refusal, ResidencyError,
    ResidencyEvent, ResidencyLine, Residing, TimeoutPhase, timeout,
};
use crate::skin_atlas::{self, AtlasPages, UploadError};

pub(super) struct Ticket {
    pub(super) id: u64,
    pub(super) key: NativeCreate,
    native: Native,
    value: u64,
    charge: u64,
    requested: TimeUs,
    deadline: Deadline,
}

pub(super) struct StagingCreation {
    pub(super) kind: ScreenKind,
    pub(super) bundle: Arc<SkinBundle>,
    pub(super) entry: Option<usize>,
    pub(super) t: Ticket,
}

pub(super) struct PagesCreation {
    pub(super) pages: Arc<PackedPages>,
    pub(super) entry: usize,
    pub(super) t: Ticket,
    #[cfg(any(test, feature = "dev-tools"))]
    pub(super) began: std::time::Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Seen {
    Pending,
    Ready,
    TimedOut,
    Removed,
}

pub(super) enum Started {
    Async(Ticket),
    Sync,
}

impl Renderer {
    pub(super) fn creation_now(&self) -> TimeUs {
        if let Some(c) = &self.creation_clock {
            return c.now();
        }
        self.slice_clock.now()
    }

    pub fn set_deadline_clock(&mut self, clock: Arc<dyn bms_model::TimeSource>) {
        self.creation_clock = Some(clock);
    }

    pub fn set_ticket_deadline(&mut self, deadline: Deadline) {
        self.ticket_deadline = Some(deadline);
    }

    #[must_use]
    pub const fn array_creation(&self) -> (&'static str, &'static str) {
        self.creation_path.describe()
    }

    pub fn take_residency_line(&mut self) -> Option<ResidencyLine> {
        let first = self.residency_lines.iter().position(Option::is_some)?;
        self.residency_lines.get_mut(first).and_then(Option::take)
    }

    pub fn set_residency_holder(&mut self, holder: residency::ResidencyHolder) {
        self.holder = holder;
    }

    #[cfg(feature = "dev-tools")]
    pub fn use_fake_residency(&mut self) -> crate::FakeResidency {
        let f = residency::fake::Fake::default();
        self.creation_path = Path::Async(f.residency());
        f
    }

    #[cfg(feature = "dev-tools")]
    pub fn poll_creations_now(&mut self) -> bool {
        let mut out = crate::Uploaded {
            bga: crate::BgaStep::Idle,
            staged: None,
            text: None,
            chart: None,
            pages: None,
        };
        self.poll_creations(&mut out)
    }

    #[cfg(test)]
    pub(crate) fn use_residency(&mut self, r: Box<dyn residency::Residency>) {
        self.creation_path = Path::Async(r);
    }

    #[cfg(test)]
    pub(crate) fn use_device_path(&mut self) {
        self.creation_path = residency::path(self.gpu.device(), None);
    }

    #[cfg(test)]
    pub(crate) fn set_creation_clock(&mut self, clock: Arc<bms_model::VirtualClock>) {
        self.creation_clock = Some(clock as Arc<dyn bms_model::TimeSource>);
    }

    #[cfg(test)]
    pub(crate) const fn set_fence_next(&mut self, next: u64) {
        self.fence_values.set_next(next);
    }

    #[cfg(test)]
    pub(crate) const fn sync_creations(&self) -> u32 {
        self.sync_creations
    }

    fn line(&mut self, event: ResidencyEvent, key: NativeCreate) {
        let Path::Async(r) = &self.creation_path else {
            return;
        };
        let line = ResidencyLine {
            event,
            native: r.native_size(key),
            logical: key.bytes(),
            budget: r.budget(),
        };
        if let Some(free) = self.residency_lines.iter_mut().find(|l| l.is_none()) {
            *free = Some(line);
        } else {
            self.residency_lines.rotate_left(1);
            if let Some(last) = self.residency_lines.last_mut() {
                *last = Some(line);
            }
        }
    }

    pub(super) fn native_key(&self, pages: &PackedPages) -> Option<NativeCreate> {
        let levels = page_levels(pages);
        let upload = AtlasPages {
            side: pages.side(),
            pages: &levels,
            text_layer: pages.text_layer().is_some(),
            chart_layer: pages.chart_layer().is_some(),
        };
        let layers = skin_atlas::check_pages(&upload, &self.gpu.device().limits()).ok()?;
        Some(NativeCreate {
            side: pages.side(),
            layers,
            levels: u32::try_from(skin_model::MIP_LEVELS).unwrap_or(1),
        })
    }

    pub(super) fn start_creation(
        &mut self,
        key: NativeCreate,
        id: u64,
        charge: u64,
        deadline: Option<Deadline>,
    ) -> Result<Started, RenderError> {
        let now = self.creation_now();
        let (requested, deadline) = match deadline {
            Some(d) => (TimeUs(d.at().0.saturating_sub(CREATE_BOUND.0)), d),
            None => (now, Deadline::after(now, CREATE_BOUND)),
        };
        if !matches!(self.creation_path, Path::Async(_)) || !self.fence_values.left() {
            return Ok(Started::Sync);
        }
        self.line(ResidencyEvent::Request, key);
        #[cfg(feature = "dev-tools")]
        let p_native = crate::probe::Span::start();
        let Path::Async(r) = &mut self.creation_path else {
            return Ok(Started::Sync);
        };
        let native = match r.create(key) {
            Ok(n) => n,
            Err(Refusal::Unsupported) => return Ok(Started::Sync),
            Err(Refusal::Failed) => {
                return Err(RenderError::Atlas(UploadError::Residency(
                    ResidencyError::Refused,
                )));
            }
            Err(Refusal::Removed) => {
                self.gpu.mark_lost();
                return Err(RenderError::DeviceLost);
            }
        };
        let Some(value) = self.fence_values.take() else {
            return Ok(Started::Sync);
        };
        match r.enqueue(&native, value, key.residency_flags()) {
            Ok(()) => {}
            Err(Refusal::Unsupported) => return Ok(Started::Sync),
            Err(Refusal::Failed) => {
                return Err(RenderError::Atlas(UploadError::Residency(
                    ResidencyError::Refused,
                )));
            }
            Err(Refusal::Removed) => {
                self.gpu.mark_lost();
                return Err(RenderError::DeviceLost);
            }
        }
        #[cfg(feature = "dev-tools")]
        crate::probe::cmark!("cr", "native_us", crate::probe::us(p_native.elapsed()));
        self.note_heavy();
        Ok(Started::Async(Ticket {
            id,
            key,
            native,
            value,
            charge,
            requested,
            deadline,
        }))
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(super) fn seen(&self, t: &Ticket, now: TimeUs) -> Seen {
        let Path::Async(r) = &self.creation_path else {
            return Seen::Ready;
        };
        match residency::completion(r.fence().completed(), t.value) {
            Completion::Done => Seen::Ready,
            Completion::Removed => Seen::Removed,
            Completion::Pending if t.deadline.passed(now) => Seen::TimedOut,
            Completion::Pending => Seen::Pending,
        }
    }

    pub(super) fn import(&mut self, t: Ticket) {
        debug_assert!(t.key.zeroed(), "only a zeroed array is imported");
        let desc = skin_atlas::descriptor(t.key.side, t.key.layers, t.key.levels);
        debug_assert!(
            t.key.matches(&desc),
            "the native description matches wgpu's"
        );
        let key = t.key;
        #[cfg(feature = "dev-tools")]
        crate::probe::cmark!(
            "cr",
            "ready_us",
            (self.creation_now().0 - t.requested.0).max(0)
        );
        #[cfg(feature = "dev-tools")]
        let p_import = crate::probe::Span::start();
        let device = self.gpu.device().clone();
        let Path::Async(r) = &mut self.creation_path else {
            return;
        };
        let texture = r.import(&device, t.native, &desc);
        #[cfg(feature = "dev-tools")]
        crate::probe::cmark!("cr", "import_us", crate::probe::us(p_import.elapsed()));
        self.import_texture = Some((key, texture));
        self.line(ResidencyEvent::Ready, key);
    }

    pub(super) fn retire_ticket(&mut self, t: Ticket, entry: Option<usize>, kind: ScreenKind) {
        let Path::Async(r) = &self.creation_path else {
            return;
        };
        let held = Residing {
            native: t.native,
            fence: Arc::clone(r.fence()),
            value: t.value,
            bytes: t.key.bytes(),
            charge: t.charge,
            requested: t.requested,
            deadline: t.deadline,
            deferred: std::sync::atomic::AtomicBool::new(false),
        };
        let mut f = Filled::new(Array::Residing(held), kind, Class::Other);
        f.charge = t.charge;
        let left = match entry {
            Some(i) => self.retire.fill(i, f).err(),
            None => Some(f),
        };
        if let Some(f) = left
            && let Array::Residing(held) = f.array
        {
            self.holder.hold(held);
        }
    }

    pub(super) fn withdraw_staging_creation(&mut self) {
        if let Some(c) = self.staging_creation.take() {
            self.retire_ticket(c.t, c.entry, c.kind);
        }
    }

    pub(super) fn withdraw_pages_creation(&mut self) -> Option<u64> {
        let c = self.pages_creation.take()?;
        let ticket = c.t.id;
        self.retire_ticket(c.t, Some(c.entry), ScreenKind::Result);
        Some(ticket)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(super) fn poll_creations(&mut self, out: &mut crate::Uploaded) -> bool {
        let now = self.creation_now();
        let lost = self.gpu.lost();
        if let Some(seen) = self.staging_creation.as_ref().map(|c| self.seen(&c.t, now))
            && let Some(e) = self.creation_end(seen, lost)
            && let Some(request) = self.end_staging_creation(e)
        {
            out.staged = Some(crate::StagingEnd::Refused(request));
        }
        let pages = self.pages_creation.as_ref().map(|c| self.seen(&c.t, now));
        if let Some(seen) = pages
            && let Some(e) = self.creation_end(seen, lost)
        {
            if let Some(c) = self.pages_creation.take() {
                let ticket = c.t.id;
                self.timed_out_line(&c.t, &e, now);
                self.retire_ticket(c.t, Some(c.entry), ScreenKind::Result);
                self.pages_report = Some(PagesStep::Refused(ticket, e));
            }
            return false;
        }
        pages == Some(Seen::Ready)
    }

    pub(super) fn creation_end(&self, seen: Seen, lost: bool) -> Option<RenderError> {
        match seen {
            Seen::Removed => {
                self.removed();
                Some(RenderError::DeviceLost)
            }
            _ if lost => Some(RenderError::DeviceLost),
            Seen::TimedOut => Some(timeout(TimeoutPhase::Residency)),
            Seen::Pending | Seen::Ready => None,
        }
    }

    pub(super) fn end_staging_creation(&mut self, e: RenderError) -> Option<u64> {
        let c = self.staging_creation.take()?;
        let request = c.t.id;
        self.timed_out_line(&c.t, &e, self.creation_now());
        self.retire_ticket(c.t, c.entry, c.kind);
        self.stage_failed = Some((request, e));
        Some(request)
    }

    fn timed_out_line(&mut self, t: &Ticket, e: &RenderError, now: TimeUs) {
        if matches!(
            e,
            RenderError::Atlas(UploadError::Residency(ResidencyError::Timeout { .. }))
        ) {
            let elapsed = TimeUs(now.0.saturating_sub(t.requested.0));
            self.line(ResidencyEvent::TimedOut { elapsed }, t.key);
        }
    }

    fn removed(&self) {
        if let Path::Async(r) = &self.creation_path
            && r.fence().removed()
        {
            self.gpu.mark_lost();
        }
    }

    #[must_use]
    pub fn creating(&self) -> bool {
        self.staging_creation.is_some() || self.pages_creation.is_some()
    }

    pub(super) fn creation_charge(&self) -> Option<(ScreenKind, u64)> {
        self.staging_creation.as_ref().map(|c| (c.kind, c.t.charge))
    }

    pub(super) fn pages_creation_charge(&self) -> u64 {
        self.pages_creation.as_ref().map_or(0, |c| c.t.charge)
    }

    pub(super) fn held_charge(&self) -> u64 {
        self.holder.charge()
    }

    pub(super) fn release_held(&self) -> bool {
        let released = self.holder.release_one();
        if released {
            self.note_heavy();
        }
        released
    }

    #[must_use]
    pub fn residency_pending(&self) -> Option<(usize, TimeUs)> {
        let entries = self.retire.residing();
        let held = self.holder.oldest();
        match (entries, held) {
            (None, None) => None,
            (Some(a), None) | (None, Some(a)) => Some(a),
            (Some((n, a)), Some((m, b))) => Some((n.saturating_add(m), TimeUs(a.0.min(b.0)))),
        }
    }

    pub(super) fn hand_over_residing(&mut self) {
        let removed = matches!(&self.creation_path, Path::Async(r) if r.fence().removed());
        let mut left = self.retire.take_residing();
        if let Some(c) = self.staging_creation.take()
            && let Path::Async(r) = &self.creation_path
        {
            left.push(ticket_residing(c.t, r.fence()));
        }
        if let Some(c) = self.pages_creation.take()
            && let Path::Async(r) = &self.creation_path
        {
            left.push(ticket_residing(c.t, r.fence()));
        }
        for held in left {
            if removed && held.device_removed() {
                drop(held);
            } else {
                self.holder.hold(held);
            }
        }
    }
}

fn ticket_residing(t: Ticket, fence: &residency::Fence) -> Residing {
    Residing {
        native: t.native,
        fence: Arc::clone(fence),
        value: t.value,
        bytes: t.key.bytes(),
        charge: t.charge,
        requested: t.requested,
        deadline: t.deadline,
        deferred: std::sync::atomic::AtomicBool::new(false),
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.hand_over_residing();
    }
}
