use std::time::Duration;

use skin_model::chart_image::{ChartImage, ChartTable, Fitted};

use super::tests::{chart_picture, chart_renderer, labels, refuse, stage_labels};
use super::{ChartTarget, ChartUpload, RenderError, Renderer, UploadError};

fn bands(images: [Option<&Fitted>; 3]) -> usize {
    images
        .iter()
        .flatten()
        .map(|f| {
            (0..f.levels().len())
                .map(|k| {
                    let [w, h] = f.level_size(k).unwrap();
                    let rows = (crate::UPLOAD_WRITE / crate::text_upload::padded(w).max(1)).max(1);
                    usize::try_from(u64::from(h).div_ceil(rows)).unwrap()
                })
                .sum::<usize>()
        })
        .sum()
}

fn big(side: u32) -> [Fitted; 2] {
    let s = side / 2 - 8;
    [
        chart_picture(ChartImage::Stage, side, [s, s], [10, 20, 30]),
        chart_picture(ChartImage::Back, side, [s, s], [40, 50, 60]),
    ]
}

fn boundary(
    r: &mut Renderer,
    up: &mut ChartUpload,
    images: [Option<&Fitted>; 3],
) -> Option<Result<ChartTable, RenderError>> {
    r.step_seen.set(Some(true));
    let out = r.upload_boundary_within(Duration::ZERO, &mut || false, Some((up, images)));
    r.step_seen.set(None);
    out.chart
}

fn presented(r: &Renderer) -> Option<ChartTable> {
    r.installed.as_ref().unwrap().loading().chart_images()
}

fn other(r: &Renderer) -> (tempfile::TempDir, std::sync::Arc<crate::SkinBundle>) {
    let dir = tempfile::tempdir().unwrap();
    let look = crate::test_decl::Look {
        chart: true,
        ..crate::test_decl::Look::left([0, 0, 255, 255])
    };
    let (b, _) = crate::test_decl::bundle(r, dir.path(), &look);
    (dir, b)
}

#[test]
fn a_publication_writes_a_band_a_step_and_publishes_at_its_last_completion() {
    let (mut r, _dir, side) = chart_renderer();
    let [s, b] = big(side);
    let images = [Some(&s), Some(&b), None];
    let n = bands(images);
    assert!(n >= 4, "{n} bands");
    let small = chart_picture(ChartImage::Stage, side, [64, 64], [1, 2, 3]);
    r.publish_chart_images(ChartTarget::Committed, [Some(&small), None, None])
        .unwrap();
    assert!(presented(&r).is_some());
    let mut up = r
        .begin_chart_upload(ChartTarget::Committed, images)
        .unwrap();
    assert_eq!(presented(&r), None, "unavailable from the take");
    r.chart_submissions.clear();
    for i in 1..n {
        assert!(boundary(&mut r, &mut up, images).is_none(), "band {i}");
        assert_eq!(r.chart_submissions.len(), i, "one band a step");
        assert_eq!(presented(&r), None, "no table before the last band");
    }
    let table = boundary(&mut r, &mut up, images)
        .expect("ended at its last band's completion")
        .unwrap();
    assert_eq!(r.chart_submissions.len(), n);
    assert_eq!(presented(&r), Some(table));
    assert_eq!(r.valid_chart(), Some(table));
    let whole = r
        .publish_chart_images(ChartTarget::Committed, images)
        .unwrap();
    assert_eq!(whole, table, "the whole call's table");
}

#[test]
fn a_discard_after_the_first_band_ends_it_unwritten() {
    let (mut r, _dir, side) = chart_renderer();
    let (_d, b) = other(&r);
    let token = stage_labels(&mut r, &b, &labels("T", "A", "G"), 2).unwrap();
    let [s, back] = big(side);
    let images = [Some(&s), Some(&back), None];
    let mut up = r
        .begin_chart_upload(ChartTarget::Staged(token), images)
        .unwrap();
    r.chart_submissions.clear();
    assert!(boundary(&mut r, &mut up, images).is_none());
    assert_eq!(r.chart_submissions.len(), 1);
    r.discard();
    let end = boundary(&mut r, &mut up, images).expect("ended");
    assert!(matches!(end, Err(RenderError::ChartChanged)), "{end:?}");
    assert_eq!(r.chart_submissions.len(), 1, "a band after the discard");
}

#[test]
fn a_superseding_staging_after_the_first_band_ends_it_unwritten() {
    let (mut r, _dir, side) = chart_renderer();
    let (_d, b) = other(&r);
    let token = stage_labels(&mut r, &b, &labels("T", "A", "G"), 2).unwrap();
    let [s, back] = big(side);
    let images = [Some(&s), Some(&back), None];
    let mut up = r
        .begin_chart_upload(ChartTarget::Staged(token), images)
        .unwrap();
    r.chart_submissions.clear();
    assert!(boundary(&mut r, &mut up, images).is_none());
    let (_e, c) = other(&r);
    let next = stage_labels(&mut r, &c, &labels("T", "A", "G"), 3).unwrap();
    assert_ne!(next, token);
    let end = boundary(&mut r, &mut up, images).expect("ended");
    assert!(matches!(end, Err(RenderError::ChartChanged)), "{end:?}");
    assert_eq!(r.chart_submissions.len(), 1, "a band into the next staging");
}

#[test]
fn a_replacement_after_the_first_band_ends_it_unwritten() {
    let (mut r, _dir, side) = chart_renderer();
    let [s, back] = big(side);
    let images = [Some(&s), Some(&back), None];
    let mut up = r
        .begin_chart_upload(ChartTarget::Committed, images)
        .unwrap();
    r.chart_submissions.clear();
    assert!(boundary(&mut r, &mut up, images).is_none());
    let (_d, b) = other(&r);
    crate::test_common::install(&mut r, &b, 3);
    let end = boundary(&mut r, &mut up, images).expect("ended");
    assert!(matches!(end, Err(RenderError::ChartChanged)), "{end:?}");
    assert_eq!(r.chart_submissions.len(), 1, "a band after the replacement");
    assert_eq!(presented(&r), None);
    assert_eq!(r.valid_chart(), None);
}

#[test]
fn a_loss_after_the_first_band_ends_it_unwritten() {
    let (mut r, _dir, side) = chart_renderer();
    let [s, back] = big(side);
    let images = [Some(&s), Some(&back), None];
    let mut up = r
        .begin_chart_upload(ChartTarget::Committed, images)
        .unwrap();
    r.chart_submissions.clear();
    assert!(boundary(&mut r, &mut up, images).is_none());
    r.gpu.device().destroy();
    // The device reports its loss at its next poll.
    let _ = r.gpu.device().poll(wgpu::PollType::wait_indefinitely());
    assert!(r.gpu.lost());
    let end = boundary(&mut r, &mut up, images).expect("ended");
    assert!(matches!(end, Err(RenderError::DeviceLost)), "{end:?}");
    assert_eq!(r.chart_submissions.len(), 1, "a band after the loss");
    assert_eq!(r.valid_chart(), None);
}

#[test]
fn a_refused_band_publishes_the_absent_table() {
    let (mut r, _dir, side) = chart_renderer();
    let [s, back] = big(side);
    let images = [Some(&s), Some(&back), None];
    let mut up = r
        .begin_chart_upload(ChartTarget::Committed, images)
        .unwrap();
    r.chart_fault = Some(refuse);
    let end = boundary(&mut r, &mut up, images).expect("ended");
    assert!(
        matches!(end, Err(RenderError::Atlas(UploadError::Device(_)))),
        "{end:?}"
    );
    let absent = ChartTable::ABSENT.keyed(r.chart_key().unwrap());
    assert_eq!(presented(&r), Some(absent));
}

#[test]
fn the_holds_bound_writes_no_band_past_it() {
    let (mut r, _dir, side) = chart_renderer();
    let [s, back] = big(side);
    let images = [Some(&s), Some(&back), None];
    let mut up = r
        .begin_chart_upload(ChartTarget::Committed, images)
        .unwrap();
    r.chart_submissions.clear();
    let out = r.upload_boundary_within(
        Duration::from_secs(60),
        &mut || true,
        Some((&mut up, images)),
    );
    assert!(out.chart.is_none(), "still in hand");
    assert_eq!(r.chart_submissions.len(), 0, "a band past the bound");
    assert!(boundary(&mut r, &mut up, images).is_none());
    assert_eq!(r.chart_submissions.len(), 1);
}

struct Renewed {
    looks: u32,
    current: u32,
}

impl crate::UploadGate for Renewed {
    fn past(&mut self) -> bool {
        false
    }

    fn current(&mut self, payload: crate::Payload) -> bool {
        assert_eq!(payload, crate::Payload::Chart);
        self.looks += 1;
        self.looks <= self.current
    }
}

#[test]
fn a_renewal_between_bands_of_one_boundary_ends_it_unwritten() {
    let (mut r, _dir, side) = chart_renderer();
    let [s, back] = big(side);
    let images = [Some(&s), Some(&back), None];
    let n = bands(images);
    let mut up = r
        .begin_chart_upload(ChartTarget::Committed, images)
        .unwrap();
    r.chart_submissions.clear();
    let mut gate = Renewed {
        looks: 0,
        current: u32::MAX,
    };
    let mut end = None;
    for _ in 0..n * 4 {
        r.step_seen.set(Some(true));
        let out =
            r.upload_boundary_within(Duration::from_secs(60), &mut gate, Some((&mut up, images)));
        r.step_seen.set(None);
        if let Some(e) = out.chart {
            end = Some(e);
            break;
        }
    }
    assert!(matches!(end, Some(Ok(_))), "{end:?}");
    assert_eq!(r.chart_submissions.len(), n);
    let mut up = r
        .begin_chart_upload(ChartTarget::Committed, images)
        .unwrap();
    r.chart_submissions.clear();
    let mut gate = Renewed {
        looks: 0,
        current: 2,
    };
    r.step_seen.set(Some(true));
    let out = r.upload_boundary_within(Duration::from_secs(60), &mut gate, Some((&mut up, images)));
    r.step_seen.set(None);
    assert!(
        matches!(out.chart, Some(Err(RenderError::ChartChanged))),
        "{:?}",
        out.chart
    );
    assert_eq!(r.chart_submissions.len(), 1, "a band after the renewal");
    assert_eq!(presented(&r), None);
    let mut up = r
        .begin_chart_upload(ChartTarget::Committed, images)
        .unwrap();
    r.chart_submissions.clear();
    let writes = r.queue_writes();
    let mut gate = Renewed {
        looks: 0,
        current: 1,
    };
    r.step_seen.set(Some(true));
    let out = r.upload_boundary_within(Duration::from_secs(60), &mut gate, Some((&mut up, images)));
    r.step_seen.set(None);
    assert!(
        matches!(out.chart, Some(Err(RenderError::ChartChanged))),
        "{:?}",
        out.chart
    );
    assert_eq!(r.queue_writes(), writes, "a band written after the renewal");
    assert!(r.chart_submissions.is_empty());
}
