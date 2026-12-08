use skin_model::bga::{BgaKey, CellPlace, PAGE_BUDGET, PAGE_SIDE};

use crate::gpu::Gpu;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BgaStep {
    Idle,
    Pending,
    Done(Result<(), BgaFault>),
}

pub(crate) struct BgaUpload {
    pub(crate) key: BgaKey,
    cells: Vec<(CellPlace, Vec<u8>)>,
    cell: usize,
    row: u32,
}

impl BgaUpload {
    pub(crate) fn written(&self) -> bool {
        self.cell >= self.cells.len()
    }

    #[must_use]
    pub(crate) fn bytes(&self) -> u64 {
        self.cells
            .iter()
            .map(|(_, t)| u64::try_from(t.len()).unwrap_or(u64::MAX))
            .fold(0, u64::saturating_add)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BgaFault {
    #[error("{0} pages")]
    Pages(u32),
    #[error("the array is not the one in use")]
    Stale,
    #[error("a cell outside its page")]
    Cell,
    #[error("refused by the device")]
    Refused,
}

pub(crate) struct BgaArray {
    texture: Option<wgpu::Texture>,
    pub(crate) bind: wgpu::BindGroup,
    pages: u32,
    serial: u64,
}

pub(crate) fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("bga"),
        entries: &entries(),
    })
}

pub(crate) const fn entries() -> [wgpu::BindGroupLayoutEntry; 1] {
    [wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    }]
}

fn texture(gpu: &Gpu, side: u32, pages: u32) -> wgpu::Texture {
    gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("bga"),
        size: wgpu::Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: pages,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    t: &wgpu::Texture,
) -> wgpu::BindGroup {
    let view = t.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..wgpu::TextureViewDescriptor::default()
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("bga"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&view),
        }],
    })
}

impl BgaArray {
    pub(crate) fn stand_in(gpu: &Gpu, layout: &wgpu::BindGroupLayout) -> Self {
        let t = texture(gpu, 1, 1);
        Self {
            bind: bind(gpu.device(), layout, &t),
            texture: None,
            pages: 0,
            serial: 0,
        }
    }

    pub(crate) fn new(
        gpu: &Gpu,
        layout: &wgpu::BindGroupLayout,
        pages: u32,
        serial: u64,
    ) -> Result<Self, BgaFault> {
        let limits = gpu.device().limits();
        if pages == 0
            || pages > PAGE_BUDGET
            || pages > limits.max_texture_array_layers
            || PAGE_SIDE > limits.max_texture_dimension_2d
        {
            return Err(BgaFault::Pages(pages));
        }
        let (made, refused) = crate::skin_atlas::scoped(gpu.device(), || {
            let t = texture(gpu, PAGE_SIDE, pages);
            let b = bind(gpu.device(), layout, &t);
            (t, b)
        });
        if refused.is_some() {
            return Err(BgaFault::Refused);
        }
        let (t, bind) = made;
        Ok(Self {
            texture: Some(t),
            bind,
            pages,
            serial,
        })
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn key(&self, renderer: u64) -> Option<BgaKey> {
        self.texture.as_ref().map(|_| BgaKey {
            renderer,
            array: self.serial,
        })
    }

    pub(crate) fn bytes(&self) -> u64 {
        u64::from(self.pages) * u64::from(PAGE_SIDE) * u64::from(PAGE_SIDE) * 4
    }

    pub(crate) fn upload(
        &self,
        key: BgaKey,
        cells: Vec<(CellPlace, Vec<u8>)>,
    ) -> Result<BgaUpload, BgaFault> {
        if self.texture.is_none() {
            return Err(BgaFault::Stale);
        }
        if !cells.iter().all(|(place, texels)| self.fits(place, texels)) {
            return Err(BgaFault::Cell);
        }
        Ok(BgaUpload {
            key,
            cells,
            cell: 0,
            row: 0,
        })
    }

    fn fits(&self, place: &CellPlace, texels: &[u8]) -> bool {
        let [w, h] = place.padded();
        let [x, y] = place.origin;
        place.page < self.pages
            && x.checked_add(w).is_some_and(|r| r <= PAGE_SIDE)
            && y.checked_add(h).is_some_and(|b| b <= PAGE_SIDE)
            && u64::try_from(texels.len()).ok() == Some(u64::from(w) * u64::from(h) * 4)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn write_some(
        &self,
        gpu: &Gpu,
        up: &mut BgaUpload,
        budget: u64,
        gate: &mut dyn crate::UploadGate,
    ) -> (u64, Option<crate::Refused>) {
        let Some(t) = &self.texture else {
            return (0, None);
        };
        let mut bytes = 0_u64;
        while let Some((place, texels)) = up.cells.get_mut(up.cell) {
            let [w, h] = place.padded();
            let [x, y] = place.origin;
            let row = crate::text_upload::padded(w);
            let room = budget.saturating_sub(bytes) / row.max(1);
            if room == 0 && bytes > 0 {
                return (bytes, None);
            }
            let n = u32::try_from(room.max(1))
                .unwrap_or(u32::MAX)
                .min(h.saturating_sub(up.row));
            let stride = usize::try_from(w).unwrap_or(0) * 4;
            let from = usize::try_from(up.row).unwrap_or(0) * stride;
            let to = from + usize::try_from(n).unwrap_or(0) * stride;
            if let Some(rows) = texels.get(from..to)
                && let Err(r) = crate::upload::write(
                    gpu,
                    gate,
                    crate::Payload::Bga,
                    &crate::upload::Band {
                        texture: t,
                        layer: place.page,
                        level: 0,
                        origin: [x, y + up.row],
                        size: [w, n],
                        bytes: rows,
                    },
                )
            {
                return (bytes, Some(r));
            }
            bytes = bytes.saturating_add(row * u64::from(n));
            up.row += n;
            if up.row >= h {
                *texels = Vec::new();
                up.cell += 1;
                up.row = 0;
            }
        }
        (bytes, None)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use skin_model::bga::{BgaKey, CellPlace};

    use crate::gpu::Gpu;
    use crate::{AdapterChoice, BgaFault, BgaStep, Renderer, Target, UPLOAD_TIME_SLICE};

    const QUARTER: usize = 1_024 * 1_024 * 4;

    fn renderer() -> (Renderer, BgaKey) {
        let mut r = Renderer::new(
            Target::Offscreen {
                width: 64,
                height: 64,
            },
            AdapterChoice::Warp,
        )
        .unwrap();
        let key = r.begin_bga(1).unwrap();
        r.step_cost.set(Some(UPLOAD_TIME_SLICE));
        (r, key)
    }

    fn cells() -> Vec<(CellPlace, Vec<u8>)> {
        quarters(4)
    }

    fn quarters(n: u32) -> Vec<(CellPlace, Vec<u8>)> {
        (0..n)
            .map(|i| {
                let place = CellPlace {
                    page: 0,
                    origin: [i % 4 * 1_024, i / 4 * 1_024],
                    content: [1_022, 1_022],
                };
                (place, vec![255; QUARTER])
            })
            .collect()
    }

    fn until_submitted(r: &mut Renderer, n: usize) {
        let end = Instant::now() + Duration::from_secs(30);
        while r.step_submits.get() < n {
            assert_eq!(r.bga_boundary(), BgaStep::Pending);
            assert!(Instant::now() < end, "step {n} never went");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn until_done(r: &mut Renderer) -> Result<(), BgaFault> {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            match r.bga_boundary() {
                BgaStep::Done(done) => return done,
                BgaStep::Pending => {}
                BgaStep::Idle => panic!("no batch in hand"),
            }
            assert!(Instant::now() < end, "the batch never ended");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Mappable for reading and writing at once: a validation error.
    fn refuse(gpu: &Gpu) {
        let _ = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE,
            mapped_at_creation: false,
        });
    }

    #[test]
    fn each_step_is_submitted_once() {
        let (mut r, key) = renderer();
        r.stage_bga_cells(key, cells()).unwrap();
        for step in 1..=4 {
            until_submitted(&mut r, step);
            let left = u64::try_from((4 - step) * QUARTER).unwrap();
            assert_eq!(r.bga_upload_bytes(), left, "one cell a step");
        }
        assert_eq!(until_done(&mut r), Ok(()));
        assert_eq!(
            r.step_submits.get(),
            4,
            "nothing submitted beside the steps"
        );
    }

    #[test]
    fn no_step_goes_while_the_last_is_in_flight() {
        let (mut r, key) = renderer();
        r.stage_bga_cells(key, cells()).unwrap();
        until_submitted(&mut r, 1);
        r.step_seen.set(Some(false));
        for _ in 0..5 {
            assert_eq!(r.bga_boundary(), BgaStep::Pending);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(r.step_submits.get(), 1, "nothing written while in flight");
        assert_eq!(r.bga_upload_bytes(), u64::try_from(3 * QUARTER).unwrap());
        r.step_seen.set(None);
        until_submitted(&mut r, 2);
        assert_eq!(r.bga_upload_bytes(), u64::try_from(2 * QUARTER).unwrap());
    }

    #[test]
    fn a_step_in_flight_holds_back_the_batch_that_replaces_it() {
        let (mut r, key) = renderer();
        r.stage_bga_cells(key, cells()).unwrap();
        until_submitted(&mut r, 1);
        r.step_seen.set(Some(false));
        r.stage_bga_cells(key, cells()).unwrap();
        assert_eq!(r.bga_boundary(), BgaStep::Pending);
        r.cancel_bga_upload();
        r.stage_bga_cells(key, cells()).unwrap();
        for _ in 0..3 {
            assert_eq!(r.bga_boundary(), BgaStep::Pending);
        }
        assert_eq!(r.step_submits.get(), 1, "the new batch waited");
        r.step_seen.set(None);
        until_submitted(&mut r, 2);
    }

    #[test]
    fn a_refused_submission_refuses_the_batch() {
        let (mut r, key) = renderer();
        r.step_submit_fault = Some(refuse);
        r.stage_bga_cells(key, cells()).unwrap();
        assert_eq!(r.bga_boundary(), BgaStep::Done(Err(BgaFault::Refused)));
        assert_eq!(r.step_submits.get(), 1, "its writes submitted");
        assert!(r.step.is_some(), "and in flight");
        r.step_submit_fault = None;
        r.stage_bga_cells(key, cells()).unwrap();
        assert_eq!(until_done(&mut r), Ok(()));
    }

    #[test]
    fn a_refused_write_refuses_the_batch() {
        let (mut r, key) = renderer();
        r.step_write_fault = Some(refuse);
        r.stage_bga_cells(key, cells()).unwrap();
        assert_eq!(r.bga_boundary(), BgaStep::Done(Err(BgaFault::Refused)));
        r.step_write_fault = None;
        r.stage_bga_cells(key, cells()).unwrap();
        assert_eq!(until_done(&mut r), Ok(()));
    }

    #[test]
    fn steps_go_on_within_a_boundary_until_its_time_slice() {
        assert_eq!(UPLOAD_TIME_SLICE, Duration::from_millis(4));
        let (mut r, key) = renderer();
        r.step_cost.set(Some(Duration::from_millis(1)));
        r.step_seen.set(Some(true));
        r.stage_bga_cells(key, quarters(8)).unwrap();
        assert_eq!(r.bga_boundary(), BgaStep::Pending);
        assert_eq!(r.step_submits.get(), 4, "four steps in the slice");
        assert_eq!(r.bga_upload_bytes(), u64::try_from(4 * QUARTER).unwrap());
        assert_eq!(r.bga_boundary(), BgaStep::Done(Ok(())));
        assert_eq!(r.step_submits.get(), 8);
    }

    #[test]
    fn a_1041_us_slice_takes_three_steps_of_500_us() {
        let (mut r, key) = renderer();
        r.step_cost.set(Some(Duration::from_micros(500)));
        r.step_seen.set(Some(true));
        r.stage_bga_cells(key, quarters(8)).unwrap();
        assert_eq!(
            r.bga_boundary_within(Duration::from_micros(1_041)),
            BgaStep::Pending
        );
        assert_eq!(r.step_submits.get(), 3, "three steps in the slice");
    }

    #[test]
    fn the_given_slice_clock_is_read() {
        let (mut r, key) = renderer();
        r.step_cost.set(None);
        r.step_seen.set(Some(true));
        r.set_slice_clock(std::sync::Arc::new(bms_model::VirtualClock::new(
            bms_model::TimeUs(0),
        )));
        r.stage_bga_cells(key, quarters(8)).unwrap();
        assert_eq!(
            r.bga_boundary_within(Duration::from_micros(1)),
            BgaStep::Done(Ok(()))
        );
        assert_eq!(r.step_submits.get(), 8, "every step in one boundary");
    }

    #[test]
    fn the_first_step_runs_past_a_spent_slice() {
        let (mut r, key) = renderer();
        r.step_cost.set(Some(Duration::from_micros(500)));
        r.step_seen.set(Some(true));
        r.stage_bga_cells(key, quarters(4)).unwrap();
        assert_eq!(r.bga_boundary_within(Duration::ZERO), BgaStep::Pending);
        assert_eq!(r.step_submits.get(), 1, "the first step");
    }

    fn slow(_: &Gpu) {
        std::thread::sleep(UPLOAD_TIME_SLICE * 2);
    }

    #[test]
    fn a_step_past_the_slice_ends_the_boundary_on_the_real_clock() {
        let (mut r, key) = renderer();
        r.step_cost.set(None);
        r.step_seen.set(Some(true));
        r.step_submit_fault = Some(slow);
        r.stage_bga_cells(key, quarters(4)).unwrap();
        assert_eq!(r.bga_boundary(), BgaStep::Pending);
        assert_eq!(r.step_submits.get(), 1, "no second step past the slice");
        assert_eq!(r.bga_upload_bytes(), u64::try_from(3 * QUARTER).unwrap());
    }

    #[test]
    fn a_step_in_flight_through_a_device_loss_ends_stale() {
        let (mut r, key) = renderer();
        r.step_seen.set(Some(false));
        r.stage_bga_cells(key, cells()).unwrap();
        assert_eq!(r.bga_boundary(), BgaStep::Pending);
        assert!(r.step.is_some(), "a step outstanding");
        r.gpu().device().destroy();
        // The device reports its loss at its next poll.
        let _ = r.gpu().device().poll(wgpu::PollType::wait_indefinitely());
        assert!(r.gpu().lost());
        assert_eq!(r.bga_boundary(), BgaStep::Done(Err(BgaFault::Stale)));
        assert_eq!(r.step_submits.get(), 1, "nothing written after the loss");
        assert_eq!(r.bga_key(), None);
        assert!(matches!(
            r.publish_bga(Some(key), Vec::new()),
            Err(BgaFault::Stale)
        ));
        assert_eq!(r.stage_bga_cells(key, cells()), Err(BgaFault::Stale));
        drop(r);
        let (mut again, fresh) = renderer();
        assert_ne!(fresh, key);
        assert_eq!(
            again.stage_bga_cells(key, cells()),
            Err(BgaFault::Stale),
            "the old key names nothing on the new renderer"
        );
        again.stage_bga_cells(fresh, cells()).unwrap();
        assert_eq!(until_done(&mut again), Ok(()));
        let table = again.publish_bga(Some(fresh), Vec::new()).unwrap();
        assert_eq!(table.key(), Some(fresh));
    }
}
