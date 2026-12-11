use std::time::Duration;

use bms_model::Chart;
use bms_model::{ChartBuilder, TimeUs};
use render::{CommitError, RenderError, Renderer, UploadState};

use crate::test_common::{GAUGES, attempt, context, input, offscreen, read_back, rgb_at, view};
use crate::test_decl::{Look, solid_bundle};

const W: u32 = 1_920;
const H: u32 = 1_080;
const GREEN: [u8; 4] = [0, 255, 0, 255];
const TOP: (u32, u32) = (480, 60);
const BOTTOM: (u32, u32) = (480, 1_020);

fn write_sizes(b: &render::SkinBundle) -> Vec<u64> {
    use crate::text_upload::padded;
    let pages = b.atlas_pages();
    let kept = u64::from(pages.text_layer().is_some()) + u64::from(pages.chart_layer().is_some());
    let levels = skin_model::MIP_LEVELS as u64;
    let mut sizes = vec![padded(crate::atlas::ATLAS_SIZE) * u64::from(crate::atlas::ATLAS_SIZE)];
    sizes.extend((0..kept * levels).map(|_| padded(1)));
    for _ in pages.pages() {
        for k in 0..skin_model::MIP_LEVELS {
            let s = b.side() >> k;
            let per = (crate::UPLOAD_WRITE / padded(s)).max(1);
            let mut left = u64::from(s);
            while left > 0 {
                let rows = left.min(per);
                sizes.push(padded(s) * rows);
                left -= rows;
            }
        }
    }
    sizes
}

fn steps_of(sizes: &[u64]) -> Vec<u64> {
    let mut steps = Vec::new();
    let (mut n, mut bytes) = (0_u64, 0_u64);
    for &size in sizes {
        if n > 0 && bytes + size > crate::UPLOAD_STEP {
            steps.push(n);
            (n, bytes) = (0, 0);
        }
        n += 1;
        bytes += size;
    }
    if n > 0 {
        steps.push(n);
    }
    steps
}

fn chart() -> Chart {
    ChartBuilder::new(120_000).build().unwrap()
}

fn big(r: &Renderer) -> std::sync::Arc<render::SkinBundle> {
    let b = solid_bundle(r, &Look::left(GREEN), [3_500, 3_500]);
    assert_eq!(b.side(), 3_584);
    b
}

fn colours(r: &mut Renderer) -> ([u8; 3], [u8; 3]) {
    let v = view(0, 0);
    let timing = r.frame(&input(&v, TimeUs(0), TimeUs(0), &[])).unwrap();
    assert!(timing.presented());
    let pixels = read_back(r);
    (rgb_at(&pixels, W, TOP), rgb_at(&pixels, W, BOTTOM))
}

#[test]
fn a_staging_s_steps_stop_at_the_slice() {
    let mut r = offscreen(W, H);
    let b = big(&r);
    let chart = chart();
    let ctx = context(&GAUGES, false);
    assert_eq!(
        r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1).unwrap(),
        None
    );
    assert_eq!(steps_of(&write_sizes(&b)).len(), 3);
    r.step_cost.set(Some(Duration::from_micros(500)));
    r.step_seen.set(Some(true));
    let up = r.upload_boundary_within(Duration::from_micros(501), &mut || false, None);
    assert_eq!(up.staged, None, "not every step in one boundary");
    assert_eq!(r.step_submits.get(), 2, "two steps in the slice");
    let up = r.upload_boundary_within(Duration::from_micros(501), &mut || false, None);
    assert_eq!(r.step_submits.get(), 3);
    assert!(
        matches!(up.staged, Some(crate::StagingEnd::Ready(_))),
        "{:?}",
        up.staged
    );
}

#[test]
fn a_staging_answers_ready_only_after_its_last_step() {
    let mut r = offscreen(W, H);
    let b = big(&r);
    let chart = chart();
    let ctx = context(&GAUGES, false);
    assert_eq!(
        r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1).unwrap(),
        None
    );
    let staged = r.staged().expect("staged, stepping");
    assert_eq!(r.staged_ready(), None, "nothing drawn while it steps");
    assert_eq!(
        r.upload_state(),
        UploadState::Ready,
        "created, no page written"
    );
    assert_eq!(r.commit(staged), Err(CommitError::NothingStaged));
    let mut before = 0;
    let ready = loop {
        let up = r.upload_boundary_within(Duration::from_secs(10), &mut || false, None);
        if let Some(crate::StagingEnd::Ready(t)) = up.staged {
            break t;
        }
        before += 1;
        assert!(before < 100, "never ready");
        assert_eq!(
            r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1).unwrap(),
            None,
            "not ready before its last step's completion"
        );
        assert_eq!(r.staged_ready(), None);
        if r.upload_state() == UploadState::InFlight {
            assert!(r.wait_step(Duration::from_secs(10)).unwrap());
        }
    };
    assert!(
        before >= 1,
        "its last step's completion seen at a later boundary"
    );
    assert_eq!(ready, staged);
    assert_eq!(
        r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1).unwrap(),
        Some(staged),
        "ready once its last step completed, asked again"
    );
    assert_eq!(r.staged_ready(), Some(staged));
    assert_eq!(r.upload_state(), UploadState::Idle);
    r.commit(staged).unwrap();
    assert_eq!(
        colours(&mut r),
        ([0, 255, 0], [0, 255, 0]),
        "every row written"
    );
}

#[test]
fn an_atlas_step_stays_within_its_bytes_under_one_submission() {
    let mut r = offscreen(W, H);
    let b = big(&r);
    let chart = chart();
    let ctx = context(&GAUGES, false);
    assert_eq!(
        r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1).unwrap(),
        None
    );
    let sizes = write_sizes(&b);
    let steps = steps_of(&sizes);
    assert_eq!(steps.len(), 3, "{steps:?}");
    r.step_seen.set(Some(true));
    let up = r.upload_boundary_within(Duration::from_secs(60), &mut || false, None);
    r.step_seen.set(None);
    assert_eq!(*r.step_writes.borrow(), steps);
    assert_eq!(r.step_submits.get(), 3);
    assert!(
        matches!(up.staged, Some(crate::StagingEnd::Ready(_))),
        "ready in the boundary that saw its last step"
    );
}

#[test]
fn the_holds_bound_closes_a_step_with_its_writes() {
    let mut r = offscreen(W, H);
    let b = big(&r);
    let chart = chart();
    let ctx = context(&GAUGES, false);
    assert_eq!(
        r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1).unwrap(),
        None
    );
    let sizes = write_sizes(&b);
    r.step_seen.set(Some(false));
    let mut looks = 0;
    let up = r.upload_boundary_within(
        Duration::from_secs(60),
        &mut || {
            looks += 1;
            looks > 4
        },
        None,
    );
    assert_eq!(*r.step_writes.borrow(), [3], "closed after its third write");
    assert_eq!(r.step_submits.get(), 1, "submitted");
    assert!(r.step.is_some(), "its completion registered");
    assert_eq!(up.staged, None);
    r.step_seen.set(Some(true));
    let writes = r.queue_writes();
    let _ = r.upload_boundary_within(Duration::from_secs(60), &mut || true, None);
    assert_eq!(r.step_submits.get(), 1, "no write past the bound");
    assert_eq!(r.queue_writes(), writes, "no write past the bound");
    let up = r.upload_boundary_within(Duration::from_secs(60), &mut || false, None);
    r.step_seen.set(None);
    let mut expected = vec![3];
    expected.extend(steps_of(&sizes[3..]));
    assert_eq!(*r.step_writes.borrow(), expected);
    assert!(matches!(up.staged, Some(crate::StagingEnd::Ready(_))));
}

#[test]
fn a_refused_step_retires_the_staging_and_answers_its_request() {
    fn refuse(gpu: &crate::gpu::Gpu) {
        // A copy past the end of a buffer: a validation error.
        let device = gpu.device();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4,
            usage: wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue().write_buffer(&buffer, 8, &[0; 4]);
    }
    let mut r = offscreen(W, H);
    let b = big(&r);
    let chart = chart();
    let ctx = context(&GAUGES, false);
    assert_eq!(
        r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1).unwrap(),
        None
    );
    let filled = r.filled();
    r.step_submit_fault = Some(refuse);
    let up = r.upload_boundary();
    r.step_submit_fault = None;
    assert_eq!(
        up.staged,
        Some(crate::StagingEnd::Refused(1)),
        "its one end reported"
    );
    assert_eq!(r.staged(), None, "nothing staged");
    assert_eq!(r.filled(), filled + 1, "its array in its entry");
    let e = r
        .stage_stepped(&b, &attempt(&r, &chart, &ctx), 1)
        .unwrap_err();
    assert!(matches!(e, RenderError::Atlas(_)), "{e:?}");
    assert!(e.is_refusal());
    assert!(matches!(
        r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1),
        Err(RenderError::Superseded { .. })
    ));
}

#[test]
fn a_text_band_is_at_most_one_write() {
    use crate::text_upload::{band_rows, padded};
    assert_eq!(band_rows(2_048, 1_024), 512, "8 MiB in one band");
    assert_eq!(band_rows(2_048, 100), 100);
    assert_eq!(band_rows(2_000_000, 5), 1);
    for w in [1, 64, 500, 2_048, 4_096] {
        let rows = band_rows(w, u32::MAX);
        assert!(rows >= 1);
        assert!(padded(w) * u64::from(rows) <= crate::UPLOAD_WRITE, "{w}");
    }
}

#[test]
fn a_stepped_creation_writes_nothing_until_a_boundary_admits_it() {
    let mut r = offscreen(W, H);
    let b = big(&r);
    let chart = chart();
    let ctx = context(&GAUGES, false);
    let before = r.queue_writes();
    assert_eq!(
        r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1).unwrap(),
        None
    );
    assert_eq!(r.queue_writes(), before, "the creation queued writes");
    let _ = r.upload_boundary_within(Duration::from_secs(60), &mut || true, None);
    assert_eq!(r.queue_writes(), before, "a write past the gate");
    assert_eq!(r.step_submits.get(), 0);
    r.step_seen.set(Some(false));
    let mut looks = 0;
    let _ = r.upload_boundary_within(
        Duration::from_secs(60),
        &mut || {
            looks += 1;
            looks > 2
        },
        None,
    );
    r.step_seen.set(None);
    assert_eq!(r.queue_writes(), before + 1, "one write admitted");
    assert_eq!(*r.step_writes.borrow(), [1]);
    let sizes = write_sizes(&b);
    assert_eq!(
        sizes[0],
        crate::text_upload::padded(crate::atlas::ATLAS_SIZE) * u64::from(crate::atlas::ATLAS_SIZE),
        "the initialization first"
    );
}

#[test]
fn a_lost_device_ends_a_staging_with_its_one_end() {
    let mut r = offscreen(W, H);
    let b = big(&r);
    let chart = chart();
    let ctx = context(&GAUGES, false);
    assert_eq!(
        r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1).unwrap(),
        None
    );
    r.gpu().device().destroy();
    let mut end = None;
    for _ in 0..100 {
        end = r
            .upload_boundary_within(Duration::from_secs(1), &mut || false, None)
            .staged;
        if end.is_some() || r.gpu().lost() {
            break;
        }
    }
    if end.is_none() {
        end = r
            .upload_boundary_within(Duration::from_secs(1), &mut || false, None)
            .staged;
    }
    assert_eq!(
        end,
        Some(crate::StagingEnd::Refused(1)),
        "its end reported on the loss"
    );
    assert!(matches!(
        r.stage_stepped(&b, &attempt(&r, &chart, &ctx), 1),
        Err(RenderError::DeviceLost)
    ));
}
