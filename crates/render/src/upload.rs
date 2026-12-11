use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bms_model::{TimeSource, TimeUs};

use crate::gpu::Gpu;

pub const UPLOAD_WRITE: u64 = 4 << 20;

pub const UPLOAD_STEP: u64 = 8 * UPLOAD_WRITE;

pub const UPLOAD_TIME_SLICE: Duration = Duration::from_millis(4);

#[derive(Debug)]
pub(crate) struct MonoClock {
    origin: Instant,
}

impl MonoClock {
    pub(crate) fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl TimeSource for MonoClock {
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn now(&self) -> TimeUs {
        micros(self.origin.elapsed())
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) fn micros(d: Duration) -> TimeUs {
    TimeUs(i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadState {
    Idle,
    Ready,
    InFlight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Payload {
    Staging,
    LoadingText { lifetime: u64, revision: u64 },
    Chart,
    Bga,
    Pages,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Past,
    Stale,
}

pub trait UploadGate {
    fn past(&mut self) -> bool;
    fn current(&mut self, payload: Payload) -> bool {
        let _ = payload;
        true
    }
    fn admit_write(&mut self, payload: Payload) -> Result<(), Refused> {
        if !self.current(payload) {
            return Err(Refused::Stale);
        }
        if self.past() {
            return Err(Refused::Past);
        }
        Ok(())
    }
}

impl<F: FnMut() -> bool> UploadGate for F {
    fn past(&mut self) -> bool {
        self()
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Band<'a> {
    pub(crate) texture: &'a wgpu::Texture,
    pub(crate) layer: u32,
    pub(crate) level: u32,
    pub(crate) origin: [u32; 2],
    pub(crate) size: [u32; 2],
    pub(crate) bytes: &'a [u8],
}

impl Band<'_> {
    pub(crate) fn staged(&self) -> u64 {
        let [w, h] = self.size;
        crate::text_upload::padded(w) * u64::from(h)
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) fn write(
    gpu: &Gpu,
    gate: &mut dyn UploadGate,
    payload: Payload,
    band: &Band<'_>,
) -> Result<u64, Refused> {
    gate.admit_write(payload)?;
    put(gpu, band);
    Ok(band.staged())
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) fn write_unpaced(gpu: &Gpu, band: &Band<'_>) {
    put(gpu, band);
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) fn write_buffer_unpaced(gpu: &Gpu, buffer: &wgpu::Buffer, offset: u64, bytes: &[u8]) {
    gpu.count_write();
    gpu.queue().write_buffer(buffer, offset, bytes);
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub(crate) fn write_buffer_with_unpaced(
    gpu: &Gpu,
    buffer: &wgpu::Buffer,
    offset: u64,
    size: wgpu::BufferSize,
    fill: impl FnOnce(&mut dyn FnMut(usize, &[u8]) -> bool) -> bool,
) -> bool {
    let Some(mut view) = gpu.queue().write_buffer_with(buffer, offset, size) else {
        return false;
    };
    gpu.count_write();
    let len = view.len();
    let mut put = |at: usize, bytes: &[u8]| {
        let Some(end) = at.checked_add(bytes.len()).filter(|&e| e <= len) else {
            return false;
        };
        view.slice(at..end).copy_from_slice(bytes);
        true
    };
    fill(&mut put)
}

#[cfg(feature = "dev-tools")]
pub(crate) fn refuse(gpu: &Gpu) {
    let _ = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("refused"),
        size: wgpu::Extent3d {
            width: 0,
            height: 0,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn put(gpu: &Gpu, band: &Band<'_>) {
    let [x, y] = band.origin;
    let [w, h] = band.size;
    gpu.count_write();
    gpu.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: band.texture,
            mip_level: band.level,
            origin: wgpu::Origin3d {
                x,
                y,
                z: band.layer,
            },
            aspect: wgpu::TextureAspect::All,
        },
        band.bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
}

pub type ChartBands<'a> = (
    &'a mut crate::ChartUpload,
    [Option<&'a skin_model::chart_image::Fitted>; 3],
);

#[cfg(feature = "dev-tools")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextCount {
    pub first: u32,
    pub target: u32,
    pub key: u32,
    pub revision: u32,
    pub installs: u32,
    pub drops: u32,
}

#[derive(Debug)]
pub struct Uploaded {
    pub bga: crate::BgaStep,
    pub staged: Option<StagingEnd>,
    pub text: Option<crate::TextDone>,
    pub chart: Option<Result<skin_model::chart_image::ChartTable, crate::RenderError>>,
    pub pages: Option<crate::PagesStep>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StagingEnd {
    Ready(crate::PreparedToken),
    Refused(u64),
}

pub(crate) struct InFlight {
    done: Arc<AtomicBool>,
    index: wgpu::SubmissionIndex,
    staged: (u64, Payload),
    #[cfg(feature = "dev-tools")]
    at: std::time::Instant,
}

impl InFlight {
    pub(crate) fn register(
        gpu: &Gpu,
        index: wgpu::SubmissionIndex,
        staged: u64,
        payload: Payload,
    ) -> Self {
        #[cfg(feature = "dev-tools")]
        crate::probe::STEPS.fetch_add(1, Ordering::Relaxed);
        let done = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&done);
        gpu.queue()
            .on_submitted_work_done(move || flag.store(true, Ordering::Release));
        Self {
            done,
            index,
            staged: (staged, payload),
            #[cfg(feature = "dev-tools")]
            at: std::time::Instant::now(),
        }
    }

    pub(crate) fn staged_for(&self, payload: Payload) -> u64 {
        let (bytes, of) = self.staged;
        if of == payload && !self.done.load(Ordering::Acquire) {
            bytes
        } else {
            0
        }
    }

    pub(crate) fn seen(&self, #[cfg(feature = "dev-tools")] delay: Option<Duration>) -> bool {
        #[cfg(feature = "dev-tools")]
        if delay.is_some_and(|d| self.at.elapsed() < d) {
            return false;
        }
        self.done.load(Ordering::Acquire)
    }

    pub(crate) fn wait(
        &self,
        gpu: &Gpu,
        timeout: Duration,
        #[cfg(feature = "dev-tools")] delay: Option<Duration>,
    ) -> Result<bool, wgpu::PollError> {
        self.wait_with(
            timeout,
            #[cfg(feature = "dev-tools")]
            delay,
            |kind| gpu.device().poll(kind),
        )
    }

    fn wait_with(
        &self,
        timeout: Duration,
        #[cfg(feature = "dev-tools")] delay: Option<Duration>,
        poll: impl FnOnce(wgpu::PollType) -> Result<wgpu::PollStatus, wgpu::PollError>,
    ) -> Result<bool, wgpu::PollError> {
        let start = std::time::Instant::now();
        if !self.done.load(Ordering::Acquire) {
            let polled = poll(wgpu::PollType::Wait {
                submission_index: Some(self.index.clone()),
                timeout: Some(timeout),
            });
            #[cfg(feature = "dev-tools")]
            if delay.is_none() {
                crate::probe::gpu_wait(start.elapsed(), Some(timeout), false);
            }
            match polled {
                Ok(_) | Err(wgpu::PollError::Timeout) => {}
                Err(e) => return Err(e),
            }
        }
        #[cfg(feature = "dev-tools")]
        if let Some(d) = delay {
            let due = d.saturating_sub(self.at.elapsed());
            let left = timeout.saturating_sub(start.elapsed());
            std::thread::sleep(due.min(left));
            crate::probe::gpu_wait(start.elapsed(), Some(timeout), false);
            return Ok(self.seen(Some(d)));
        }
        let _ = start;
        Ok(self.done.load(Ordering::Acquire))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::{InFlight, Payload};

    const TIMEOUT: Duration = Duration::from_millis(4);

    fn in_flight(done: bool) -> InFlight {
        let instance = crate::gpu::instance();
        let adapter = crate::gpu::adapter(&instance, crate::AdapterChoice::Warp, None).unwrap();
        let gpu = crate::gpu::device(&adapter).unwrap();
        let index = gpu.queue().submit([]);
        InFlight {
            done: Arc::new(AtomicBool::new(done)),
            index,
            staged: (0, Payload::Staging),
            #[cfg(feature = "dev-tools")]
            at: std::time::Instant::now(),
        }
    }

    fn wait(
        f: &InFlight,
        poll: impl FnOnce(wgpu::PollType) -> Result<wgpu::PollStatus, wgpu::PollError>,
    ) -> Result<bool, wgpu::PollError> {
        f.wait_with(
            TIMEOUT,
            #[cfg(feature = "dev-tools")]
            None,
            poll,
        )
    }

    #[test]
    fn a_wait_not_done_polls_its_submission_with_its_timeout() {
        let f = in_flight(false);
        let asked = RefCell::new(None);
        let r = wait(&f, |kind| {
            *asked.borrow_mut() = Some(kind);
            Err(wgpu::PollError::Timeout)
        });
        assert!(
            matches!(
                asked.take(),
                Some(wgpu::PollType::Wait {
                    submission_index: Some(_),
                    timeout: Some(TIMEOUT),
                })
            ),
            "the poll asked"
        );
        assert!(matches!(r, Ok(false)), "{r:?}");
    }

    #[test]
    fn a_poll_that_sees_the_step_done_answers_done() {
        let f = in_flight(false);
        let r = wait(&f, |_| {
            f.done.store(true, Ordering::Release);
            Ok(wgpu::PollStatus::WaitSucceeded)
        });
        assert!(matches!(r, Ok(true)), "{r:?}");
    }

    #[test]
    fn a_step_already_done_is_not_polled() {
        let f = in_flight(true);
        let r = wait(&f, |_| panic!("polled a step already done"));
        assert!(matches!(r, Ok(true)), "{r:?}");
    }

    #[test]
    fn a_poll_error_other_than_its_timeout_is_returned() {
        let f = in_flight(false);
        let r = wait(&f, |_| Err(wgpu::PollError::WrongSubmissionIndex(2, 1)));
        assert!(
            matches!(r, Err(wgpu::PollError::WrongSubmissionIndex(2, 1))),
            "{r:?}"
        );
    }
}
