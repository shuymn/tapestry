use std::sync::Arc;
use std::time::Duration;

use skin_model::PackedPages;

use super::tests::refuse;
use super::{MemoryWitness, PagesBegun, PagesStep, Renderer, ScreenKind};
use crate::decl::pages_texels;

fn fixture() -> (
    Renderer,
    [Arc<crate::SkinBundle>; 2],
    [tempfile::TempDir; 2],
) {
    let r = crate::test_common::offscreen(1_920, 1_080);
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let look = |rgba| crate::test_decl::Look {
        side: 600,
        ..crate::test_decl::Look::left(rgba)
    };
    let (a, _) = crate::test_decl::bundle(&r, da.path(), &look([255, 0, 0, 255]));
    let (b, _) = crate::test_decl::bundle(&r, db.path(), &look([0, 0, 255, 255]));
    (r, [a, b], [da, db])
}

fn boundary(r: &mut Renderer) -> Option<PagesStep> {
    r.step_seen.set(Some(true));
    let out = r.upload_boundary_within(Duration::ZERO, &mut || false, None);
    r.step_seen.set(None);
    out.pages
}

fn until_end(r: &mut Renderer) -> (usize, PagesStep) {
    let before = r.step_submits.get();
    for _ in 0..10_000 {
        if let Some(end) = boundary(r) {
            return (r.step_submits.get() - before, end);
        }
    }
    panic!("the upload never ended");
}

fn installed(r: &Renderer) -> Option<skin_model::AtlasId> {
    r.installed_pages(ScreenKind::Result).map(|p| p.id())
}

fn pages(b: &crate::SkinBundle) -> &Arc<PackedPages> {
    b.atlas_pages()
}

#[test]
fn an_upload_steps_and_installs_only_at_its_publication() {
    let (mut r, [a, _], _dirs) = fixture();
    let p = pages(&a);
    assert_eq!(r.begin_pages(p, 1).unwrap(), PagesBegun::Begun);
    assert_eq!(r.pages_in_hand(), Some(1));
    assert_eq!(r.admission().charge(ScreenKind::Result), pages_texels(p));
    assert_eq!(installed(&r), None);
    let (steps, end) = until_end(&mut r);
    assert!(steps > 1, "{steps} steps");
    assert!(matches!(end, PagesStep::Written(1)), "{end:?}");
    assert_eq!(installed(&r), None, "written, not published");
    assert_eq!(r.publish_pages(), Some(1));
    assert_eq!(r.pages_in_hand(), None);
    assert_eq!(installed(&r), Some(p.id()));
    assert_eq!(r.admission().charge(ScreenKind::Result), pages_texels(p));
    assert!(boundary(&mut r).is_none(), "nothing left to report");
}

#[test]
fn a_begin_of_the_installed_pages_takes_nothing() {
    let (mut r, [a, _], _dirs) = fixture();
    let p = pages(&a);
    let token = r.install_pages(ScreenKind::Result, p, 1).unwrap();
    r.commit(token).unwrap();
    let uploads = r.atlas_uploads();
    assert_eq!(r.begin_pages(p, 1).unwrap(), PagesBegun::Installed);
    assert_eq!(r.atlas_uploads(), uploads);
    assert_eq!(r.pages_in_hand(), None);
    assert_eq!(installed(&r), Some(p.id()));
}

#[test]
fn a_withdrawal_after_the_begin_keeps_the_release_and_retires_the_array() {
    let (mut r, [a, b], _dirs) = fixture();
    let token = r.install_pages(ScreenKind::Result, pages(&a), 1).unwrap();
    r.commit(token).unwrap();
    assert_eq!(r.begin_pages(pages(&b), 1).unwrap(), PagesBegun::Begun);
    assert_eq!(installed(&r), None, "released at the begin");
    assert!(boundary(&mut r).is_none());
    assert_eq!(r.withdraw_pages(), Some(1));
    assert_eq!(installed(&r), None);
    assert_eq!(r.pages_in_hand(), None);
    let kept = r.retained_atlases(ScreenKind::Result);
    for id in [pages(&a).id(), pages(&b).id()] {
        assert!(kept.contains(&Some(id)), "{kept:?}");
    }
    assert!(
        boundary(&mut r).is_none(),
        "the owner's withdrawal is not reported"
    );
}

#[test]
fn a_play_staging_leaves_the_upload() {
    let (mut r, [a, b], _dirs) = fixture();
    assert_eq!(r.begin_pages(pages(&b), 1).unwrap(), PagesBegun::Begun);
    crate::test_common::install(&mut r, &a, 1);
    assert_eq!(r.pages_in_hand(), Some(1));
    let token = r.install(ScreenKind::Play, &a, 2).unwrap();
    r.discard();
    let _ = token;
    assert_eq!(r.pages_in_hand(), Some(1));
    let (_, end) = until_end(&mut r);
    assert!(matches!(end, PagesStep::Written(1)), "{end:?}");
    assert_eq!(r.publish_pages(), Some(1));
    assert_eq!(installed(&r), Some(pages(&b).id()));
}

#[test]
fn the_result_kinds_own_operations_withdraw_it() {
    let (mut r, [a, b], _dirs) = fixture();
    assert_eq!(r.begin_pages(pages(&b), 1).unwrap(), PagesBegun::Begun);
    r.remove(ScreenKind::Result);
    assert_eq!(r.pages_in_hand(), None);
    assert!(matches!(boundary(&mut r), Some(PagesStep::Withdrawn(1))));
    assert_eq!(r.begin_pages(pages(&b), 2).unwrap(), PagesBegun::Begun);
    r.restore_pages(ScreenKind::Result, pages(&a)).unwrap();
    assert!(matches!(boundary(&mut r), Some(PagesStep::Withdrawn(2))));
    assert_eq!(r.begin_pages(pages(&b), 3).unwrap(), PagesBegun::Begun);
    r.disable_result();
    assert!(matches!(boundary(&mut r), Some(PagesStep::Withdrawn(3))));
    assert_eq!(installed(&r), None);
}

#[test]
fn a_refused_step_ends_the_upload() {
    let (mut r, [_, b], _dirs) = fixture();
    assert_eq!(r.begin_pages(pages(&b), 1).unwrap(), PagesBegun::Begun);
    r.step_write_fault = Some(refuse);
    let end = boundary(&mut r);
    r.step_write_fault = None;
    assert!(
        matches!(end, None | Some(PagesStep::Refused(1, _))),
        "{end:?}"
    );
    let end = end.or_else(|| boundary(&mut r));
    assert!(matches!(end, Some(PagesStep::Refused(1, _))), "{end:?}");
    assert_eq!(r.pages_in_hand(), None);
    assert_eq!(installed(&r), None);
    assert_eq!(r.publish_pages(), None);
}

#[test]
fn a_pages_begin_counts_the_staged_play_array() {
    const MI: u64 = 1 << 20;
    let (mut r, [a, b], _dirs) = fixture();
    let dc = tempfile::tempdir().unwrap();
    let (c, _) = crate::test_decl::bundle(
        &r,
        dc.path(),
        &crate::test_decl::Look {
            side: 600,
            ..crate::test_decl::Look::left([0, 255, 0, 255])
        },
    );
    r.state_charge(&a, 656 * MI);
    let token = r.install(ScreenKind::Selection, &a, 1).unwrap();
    r.commit(token).unwrap();
    r.state_candidate_charge(&c, 240 * MI);
    let chart = bms_model::ChartBuilder::new(120_000).build().unwrap();
    let ctx = crate::test_common::context(&crate::test_common::GAUGES, false);
    let input = crate::test_common::attempt(&r, &chart, &ctx);
    assert_eq!(
        r.stage_stepped(&c, &input, 2).unwrap(),
        None,
        "staged, unwritten"
    );
    let p = pages(&b);
    let e = r.begin_pages(p, 1).unwrap_err();
    assert!(
        matches!(
            e,
            crate::RenderError::Admission { kind: ScreenKind::Result, needed, limit }
                if needed == 896 * MI + pages_texels(p) && limit == crate::SHARED_TEXELS
        ),
        "{e:?}"
    );
    assert_eq!(r.pages_in_hand(), None);
}

#[test]
fn the_witness_counts_the_upload_in_hand() {
    let (mut r, [a, _], _dirs) = fixture();
    let p = pages(&a);
    assert_eq!(r.memory().pages_upload, 0);
    assert_eq!(r.begin_pages(p, 1).unwrap(), PagesBegun::Begun);
    let held = r.memory();
    assert!(held.pages_upload > 0, "{held:?}");
    assert_eq!(held.result_atlas, 0);
    let without = MemoryWitness {
        pages_upload: 0,
        ..held
    };
    assert_eq!(
        held.total(),
        without.total() + held.pages_upload,
        "in the total"
    );
    let (_, end) = until_end(&mut r);
    assert!(matches!(end, PagesStep::Written(1)), "{end:?}");
    assert_eq!(r.publish_pages(), Some(1));
    let published = r.memory();
    assert_eq!(published.pages_upload, 0);
    assert!(published.result_atlas > 0);
}

#[test]
fn a_pages_begin_counts_play_at_its_larger_charge() {
    const MI: u64 = 1 << 20;
    let chart = bms_model::ChartBuilder::new(120_000).build().unwrap();
    let ctx = crate::test_common::context(&crate::test_common::GAUGES, false);
    for staged in [true, false] {
        let (mut r, [a, b], _dirs) = fixture();
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let look = |rgba, side| crate::test_decl::Look {
            side,
            ..crate::test_decl::Look::left(rgba)
        };
        let (played, _) = crate::test_decl::bundle(&r, dirs[0].path(), &look([9, 9, 9, 255], 500));
        let (candidate, _) =
            crate::test_decl::bundle(&r, dirs[1].path(), &look([0, 255, 0, 255], 700));
        let p = pages(&b);
        let pages_mi = pages_texels(p);
        assert!(pages_mi < 250 * MI);
        r.state_charge(&a, 430 * MI);
        let token = r.install(ScreenKind::Selection, &a, 1).unwrap();
        r.commit(token).unwrap();
        r.state_charge(&played, 120 * MI);
        let token = r.install(ScreenKind::Play, &played, 2).unwrap();
        r.commit(token).unwrap();
        if staged {
            r.state_candidate_charge(&candidate, 240 * MI);
            let input = crate::test_common::attempt(&r, &chart, &ctx);
            assert_eq!(r.stage_stepped(&candidate, &input, 3).unwrap(), None);
        }
        r.state_charge(&a, 430 * MI + 250 * MI - pages_mi);
        if staged {
            let e = r.begin_pages(p, 1).unwrap_err();
            assert!(
                matches!(
                    e,
                    crate::RenderError::Admission { kind: ScreenKind::Result, needed, limit }
                        if needed == 920 * MI && limit == crate::SHARED_TEXELS
                ),
                "920 Mi admitted: {e:?}"
            );
            assert_eq!(r.pages_in_hand(), None);
        } else {
            assert_eq!(r.begin_pages(p, 1).unwrap(), PagesBegun::Begun, "800 Mi");
        }
    }
}

#[test]
fn the_witness_counts_the_pages_step_in_flight() {
    let (mut r, [a, _], _dirs) = fixture();
    assert_eq!(r.begin_pages(pages(&a), 1).unwrap(), PagesBegun::Begun);
    let held = r.memory().pages_upload;
    let base = r
        .pages_upload
        .as_ref()
        .map(|u| u.res.atlas.bytes() + u.res.text_cache.bytes())
        .unwrap();
    assert_eq!(held, base, "before its first step");
    r.step_seen.set(Some(false));
    let _ = r.upload_boundary_within(Duration::from_secs(60), &mut || false, None);
    let in_flight = r.memory().pages_upload;
    assert!(in_flight > base, "its step in flight: {in_flight} {base}");
    assert!(in_flight - base <= crate::UPLOAD_STEP);
    r.step_seen.set(Some(true));
    let _ = r.upload_boundary_within(Duration::ZERO, &mut || true, None);
    r.step_seen.set(None);
    assert_eq!(r.memory().pages_upload, base, "its step seen complete");
}

#[test]
fn a_pages_begin_writes_nothing_beside_a_step_in_flight() {
    let (mut r, [_, b], _dirs) = fixture();
    let chart = bms_model::ChartBuilder::new(120_000).build().unwrap();
    let ctx = crate::test_common::context(&crate::test_common::GAUGES, false);
    let dir = tempfile::tempdir().unwrap();
    let (c, _) = crate::test_decl::bundle(
        &r,
        dir.path(),
        &crate::test_decl::Look {
            side: 700,
            ..crate::test_decl::Look::left([0, 255, 0, 255])
        },
    );
    let input = crate::test_common::attempt(&r, &chart, &ctx);
    assert_eq!(r.stage_stepped(&c, &input, 2).unwrap(), None);
    r.step_seen.set(Some(false));
    let _ = r.upload_boundary_within(Duration::from_secs(60), &mut || false, None);
    assert_eq!(r.step_submits.get(), 1, "play's step in flight");
    let (writes, submissions) = (r.queue_writes(), r.gpu().latest());
    assert_eq!(r.begin_pages(pages(&b), 1).unwrap(), PagesBegun::Begun);
    r.step_seen.set(None);
    assert_eq!(r.queue_writes(), writes, "the begin queued writes");
    assert!(
        r.gpu().latest() <= submissions + 1,
        "the begin submitted more than its empty creation"
    );
}
