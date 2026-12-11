use std::sync::Arc;
#[cfg(any(test, feature = "dev-tools"))]
use std::time::Instant;

use skin_model::PackedPages;

use super::{
    Hold, Holder, PagesRes, Pending, PendingRes, PreparedToken, RenderError, Renderer, ScreenKind,
    UploadError, pages_texels, skin_atlas,
};

pub(super) struct PagesUpload {
    pub(super) ticket: u64,
    pub(super) res: PagesRes,
    writes: skin_atlas::AtlasWrites,
    entry: Option<usize>,
    pub(super) written: bool,
    #[cfg(any(test, feature = "dev-tools"))]
    timing: (Instant, Instant),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PagesBegun {
    Installed,
    Begun,
}

#[derive(Debug)]
pub enum PagesStep {
    Written(u64),
    Refused(u64, RenderError),
    Withdrawn(u64),
}

impl Renderer {
    pub fn begin_pages(
        &mut self,
        pages: &Arc<PackedPages>,
        ticket: u64,
    ) -> Result<PagesBegun, RenderError> {
        let kind = ScreenKind::Result;
        let deadline = self.ticket_deadline.take();
        if self.result_disabled {
            return Err(RenderError::ResultDisabled);
        }
        if let Some(t) = self.withdraw_pages() {
            self.pages_report = Some(PagesStep::Withdrawn(t));
        }
        if self.committed_atlas(kind) == Some(pages.id()) {
            return Ok(PagesBegun::Installed);
        }
        if self.pages_room_waits(pages) {
            return Err(RenderError::RoomPending { kind });
        }
        #[cfg(any(test, feature = "dev-tools"))]
        let began = Instant::now();
        let entry = self.reserve_room(Hold::Staging(kind), kind)?;
        self.release(kind);
        match self.start_pages_creation(pages, ticket, entry, deadline) {
            Ok(true) => return Ok(PagesBegun::Begun),
            Ok(false) => {}
            Err(e) => {
                self.retire.release(entry);
                return Err(e);
            }
        }
        self.staging_entry = Some(entry);
        let res = self.pages_array(pages);
        self.staging_entry = None;
        #[cfg(any(test, feature = "dev-tools"))]
        {
            self.upload_timing = None;
        }
        match res {
            Ok(res) => {
                let writes = skin_atlas::AtlasWrites::new(Arc::clone(pages), &res.atlas);
                self.pages_upload = Some(PagesUpload {
                    ticket,
                    res,
                    writes,
                    entry: Some(entry),
                    written: false,
                    #[cfg(any(test, feature = "dev-tools"))]
                    timing: (began, began),
                });
                Ok(PagesBegun::Begun)
            }
            Err(e) => {
                self.retire.release(entry);
                Err(e)
            }
        }
    }

    fn start_pages_creation(
        &mut self,
        pages: &Arc<PackedPages>,
        ticket: u64,
        entry: usize,
        deadline: Option<bms_model::Deadline>,
    ) -> Result<bool, RenderError> {
        if !matches!(self.creation_path, crate::residency::Path::Async(_)) {
            return Ok(false);
        }
        let Some(key) = self.native_key(pages) else {
            return Ok(false);
        };
        let charge = pages_texels(pages);
        self.staging_entry = Some(entry);
        let admitted = self.admit_reclaiming(ScreenKind::Result, charge);
        self.staging_entry = None;
        admitted?;
        match self.start_creation(key, ticket, charge, deadline)? {
            super::creation::Started::Async(t) => {
                self.pages_creation = Some(super::creation::PagesCreation {
                    pages: Arc::clone(pages),
                    entry,
                    t,
                    #[cfg(any(test, feature = "dev-tools"))]
                    began: Instant::now(),
                });
                Ok(true)
            }
            super::creation::Started::Sync => Ok(false),
        }
    }

    pub(super) fn finish_pages_creation(&mut self) {
        let Some(c) = self.pages_creation.take() else {
            return;
        };
        let ticket = c.t.id;
        self.import(c.t);
        self.staging_entry = Some(c.entry);
        let res = self.pages_array(&c.pages);
        self.staging_entry = None;
        self.import_texture = None;
        match res {
            Ok(res) => {
                let writes = skin_atlas::AtlasWrites::new(Arc::clone(&c.pages), &res.atlas);
                self.pages_upload = Some(PagesUpload {
                    ticket,
                    res,
                    writes,
                    entry: Some(c.entry),
                    written: false,
                    #[cfg(any(test, feature = "dev-tools"))]
                    timing: (c.began, c.began),
                });
            }
            Err(e) => {
                self.retire.release(c.entry);
                self.pages_report = Some(PagesStep::Refused(ticket, e));
            }
        }
    }

    fn pages_array(&mut self, pages: &Arc<PackedPages>) -> Result<PagesRes, RenderError> {
        self.admit_reclaiming(ScreenKind::Result, pages_texels(pages))?;
        let (atlas, atlas_bind, _, text_cache) = self.upload_array(pages, None, true)?;
        Ok(PagesRes {
            pages: Arc::clone(pages),
            atlas,
            atlas_bind,
            text_cache,
        })
    }

    #[must_use]
    pub fn pages_in_hand(&self) -> Option<u64> {
        self.pages_upload
            .as_ref()
            .map(|u| u.ticket)
            .or_else(|| self.pages_creation.as_ref().map(|c| c.t.id))
    }

    pub fn publish_pages(&mut self) -> Option<u64> {
        if !self.pages_upload.as_ref().is_some_and(|u| u.written) {
            return None;
        }
        let up = self.pages_upload.take()?;
        self.staged_result_text = None;
        self.result_pages = Some(up.res);
        self.stand(up.entry, ScreenKind::Result);
        Some(up.ticket)
    }

    pub fn withdraw_pages(&mut self) -> Option<u64> {
        if let Some(t) = self.withdraw_pages_creation() {
            return Some(t);
        }
        let up = self.pages_upload.take()?;
        let ticket = up.ticket;
        self.retire_pages(up);
        Some(ticket)
    }

    pub(super) fn end_pages_upload(&mut self) {
        if let Some(t) = self.withdraw_pages() {
            self.pages_report = Some(PagesStep::Withdrawn(t));
        }
    }

    fn retire_pages(&mut self, up: PagesUpload) {
        self.retire_candidate(Pending {
            token: PreparedToken {
                request: 0,
                device: self.id,
                kind: ScreenKind::Result,
            },
            skin: None,
            pages: None,
            res: PendingRes::Pages(Some(Box::new(up.res))),
            text: Holder::default(),
            loading: Holder::default(),
            chart: None,
            pool: None,
            entry: up.entry,
            writes: None,
            text_up: None,
        });
    }

    pub(super) fn pages_steps(&self) -> bool {
        self.pages_upload.as_ref().is_some_and(|u| !u.written)
    }

    pub(super) fn pages_completed(&mut self) -> Option<u64> {
        let up = self.pages_upload.as_mut()?;
        if up.written || !up.writes.written() {
            return None;
        }
        up.written = true;
        let ticket = up.ticket;
        #[cfg(any(test, feature = "dev-tools"))]
        {
            let (began, last) = up.timing;
            self.upload_timing = Some(super::UploadTiming {
                written: last.duration_since(began),
                done: Some(last.elapsed()),
            });
        }
        Some(ticket)
    }

    pub(super) fn write_pages_step(
        &mut self,
        budget: bms_model::Deadline,
        past: &mut dyn crate::UploadGate,
    ) -> super::AtlasStep {
        let clock = self.slice_source();
        #[cfg(test)]
        let (write_fault, submit_fault, submits, counts) = (
            self.step_write_fault,
            self.step_submit_fault,
            &self.step_submits,
            &self.step_writes,
        );
        #[cfg(feature = "dev-tools")]
        let refuse = std::mem::take(&mut self.step_refusal);
        let gpu = &self.gpu;
        let Some(up) = self.pages_upload.as_mut() else {
            return super::AtlasStep::Nothing;
        };
        if up.writes.written() {
            return super::AtlasStep::Nothing;
        }
        let (atlas, writes) = (&up.res.atlas, &mut up.writes);
        let (submitted, refused) = skin_atlas::scoped(gpu.device(), || {
            #[cfg(test)]
            if let Some(f) = write_fault {
                f(gpu);
            }
            #[cfg(feature = "dev-tools")]
            if refuse {
                crate::upload::refuse(gpu);
            }
            let (n, staged) =
                super::atlas_writes(gpu, atlas, writes, past, crate::Payload::Pages, || {
                    budget.passed(clock.now())
                });
            if n == 0 {
                return None;
            }
            #[cfg(test)]
            {
                counts.borrow_mut().push(n);
                if let Some(f) = submit_fault {
                    f(gpu);
                }
                submits.set(submits.get() + 1);
            }
            Some((gpu.submit([]), staged))
        });
        let Some(((number, index), staged)) = submitted else {
            return super::AtlasStep::Nothing;
        };
        atlas.mark(number);
        #[cfg(any(test, feature = "dev-tools"))]
        {
            up.timing.1 = Instant::now();
        }
        self.step = Some(crate::upload::InFlight::register(
            &self.gpu,
            index,
            staged,
            crate::Payload::Pages,
        ));
        if let Some(e) = refused
            && let Some(up) = self.pages_upload.take()
        {
            let ticket = up.ticket;
            self.retire_pages(up);
            self.pages_report = Some(PagesStep::Refused(
                ticket,
                RenderError::Atlas(UploadError::Device(e)),
            ));
        }
        super::AtlasStep::Stepped
    }
}
