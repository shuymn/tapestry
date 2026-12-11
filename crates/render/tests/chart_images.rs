mod common;
mod decl_support;

use bms_model::{Chart, ChartBuilder, TimeUs};
use common::{GAUGES, attempt, context, input, install, loading, offscreen, read_back, view};
use decl_support::{BACK_MARK, CHART_BACK, CHART_STAGE, Look, NO_BACK_MARK, bundle};
use render::text::MenuText;
use std::sync::Arc;

use render::{
    ChartOutcome, ChartTarget, ClipTable, LoadingFrame, LoadingOn, RenderError, SkinBundle,
};
use skin_model::chart_image::{ChartDir, ChartImage, ChartTable, Fitted, read};

const BLACK: [u8; 3] = [0; 3];
const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

fn at(pixels: &[u8], rect: [i32; 4]) -> [u8; 3] {
    let [x, y, w, h] = rect.map(|v| u32::try_from(v).unwrap());
    common::rgb_at(pixels, 1_920, (x + w / 2, y + h / 2))
}

fn frame(lifetime: u64) -> LoadingFrame<'static> {
    common::loading_frame(lifetime, TimeUs(0), TimeUs(0))
}

fn picture(which: ChartImage, side: u32, [w, h]: [u32; 2], rgb: [u8; 3]) -> Fitted {
    let d = tempfile::tempdir().unwrap();
    let [r, g, b] = rgb;
    let file = std::fs::File::create(d.path().join("p.png")).unwrap();
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    let texels = [r, g, b, 255].repeat(usize::try_from(w * h).unwrap());
    e.write_header().unwrap().write_image_data(&texels).unwrap();
    let dir = ChartDir::new(d.path()).unwrap();
    let slot = which.slot(side).unwrap().1;
    read(&dir, "p.png", &[], slot, &|| false, &|_| None)
        .image
        .unwrap()
}

fn chart_look() -> Look {
    Look {
        chart: true,
        ..Look::left([255, 0, 0, 255])
    }
}

fn chart() -> Chart {
    ChartBuilder::new(120_000).build().unwrap()
}

#[test]
fn loading_frames_draw_the_published_images() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (b, _) = bundle(&r, dir.path(), &chart_look());
    let side = b.side();
    assert!(b.chart_layer().is_some());
    install(&mut r, &b, 1);
    let p = loading(&mut r, &text, &frame(1));
    for rect in [CHART_STAGE, CHART_BACK, BACK_MARK, NO_BACK_MARK] {
        assert_eq!(at(&p, rect), BLACK, "{rect:?}: unavailable");
    }

    let stage = picture(ChartImage::Stage, side, [640, 480], GREEN);
    let back = picture(ChartImage::Back, side, [320, 240], BLUE);
    let table = r
        .publish_chart_images(ChartTarget::Committed, [Some(&stage), Some(&back), None])
        .unwrap();
    assert!(table.present(ChartImage::Stage) && table.present(ChartImage::Back));
    let p = loading(&mut r, &text, &frame(1));
    assert_eq!(at(&p, CHART_STAGE), GREEN);
    assert_eq!(at(&p, CHART_BACK), BLUE);
    assert_eq!(at(&p, BACK_MARK), RED);
    assert_eq!(at(&p, NO_BACK_MARK), BLACK);

    r.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
        .unwrap();
    let p = loading(&mut r, &text, &frame(1));
    assert_eq!(at(&p, CHART_STAGE), GREEN);
    assert_eq!(at(&p, CHART_BACK), BLACK);
    assert_eq!(at(&p, BACK_MARK), BLACK);
    assert_eq!(at(&p, NO_BACK_MARK), RED);

    let p = loading(&mut r, &text, &frame(2));
    assert_eq!(at(&p, CHART_STAGE), GREEN);
}

#[test]
fn a_prepared_attempt_draws_the_published_images() {
    let dir = tempfile::tempdir().unwrap();
    let chart = chart();
    let mut r = offscreen(1_920, 1_080);
    let (b, _) = bundle(&r, dir.path(), &chart_look());
    install(&mut r, &b, 1);
    let side = b.side();
    let back = picture(ChartImage::Back, side, [64, 64], BLUE);
    r.publish_chart_images(ChartTarget::Committed, [None, Some(&back), None])
        .unwrap();
    let ctx = context(&GAUGES, false);
    let a = attempt(&r, &chart, &ctx);
    let token = r.stage(&b, &a, 2).unwrap();
    r.commit(token).unwrap();
    let v = view(0, 0);
    r.frame(&input(&v, TimeUs(0), TimeUs(0), &[])).unwrap();
    let p = read_back(&r);
    assert_eq!(at(&p, CHART_STAGE), BLACK, "absent");
    assert_eq!(at(&p, CHART_BACK), BLUE);
    assert_eq!(at(&p, BACK_MARK), RED);
    assert_eq!(at(&p, NO_BACK_MARK), BLACK);
}

fn play_frame(r: &mut render::Renderer) -> Vec<u8> {
    let v = view(0, 0);
    r.frame(&input(&v, TimeUs(0), TimeUs(0), &[])).unwrap();
    read_back(r)
}

#[test]
fn a_staged_attempt_takes_the_images_valid_at_its_commit() {
    let dir = tempfile::tempdir().unwrap();
    let chart = chart();
    let mut r = offscreen(1_920, 1_080);
    let (b, _) = bundle(&r, dir.path(), &chart_look());
    install(&mut r, &b, 1);
    let side = b.side();
    let stage = picture(ChartImage::Stage, side, [64, 64], GREEN);
    let back = picture(ChartImage::Back, side, [64, 64], BLUE);
    let ctx = context(&GAUGES, false);

    let token = r.stage(&b, &attempt(&r, &chart, &ctx), 2).unwrap();
    r.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
        .unwrap();
    r.commit(token).unwrap();
    let p = play_frame(&mut r);
    assert_eq!(at(&p, CHART_STAGE), GREEN);
    assert_eq!(at(&p, CHART_BACK), BLACK);
    assert_eq!(at(&p, NO_BACK_MARK), RED);

    let token = r.stage(&b, &attempt(&r, &chart, &ctx), 3).unwrap();
    r.publish_chart_images(ChartTarget::Committed, [None, Some(&back), None])
        .unwrap();
    r.commit(token).unwrap();
    let p = play_frame(&mut r);
    assert_eq!(at(&p, CHART_STAGE), BLACK, "the copy staged is not drawn");
    assert_eq!(at(&p, CHART_BACK), BLUE);
    assert_eq!(at(&p, BACK_MARK), RED);
    assert_eq!(at(&p, NO_BACK_MARK), BLACK);
}

#[test]
fn a_restore_makes_the_images_unavailable_until_republished() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (b, _) = bundle(&r, dir.path(), &chart_look());
    install(&mut r, &b, 1);
    let stage = picture(ChartImage::Stage, b.side(), [64, 64], GREEN);
    r.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
        .unwrap();
    let installation = r.installation(skin_model::ScreenKind::Play).unwrap();
    assert!(installation.loading().chart_images().is_some());

    r.restore(skin_model::ScreenKind::Play, &installation)
        .unwrap();
    assert_eq!(installation.loading().chart_images(), None);
    let p = loading(&mut r, &text, &frame(1));
    for rect in [CHART_STAGE, BACK_MARK, NO_BACK_MARK] {
        assert_eq!(
            at(&p, rect),
            BLACK,
            "{rect:?}: unavailable after the restore"
        );
    }
    r.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
        .unwrap();
    let p = loading(&mut r, &text, &frame(1));
    assert_eq!(at(&p, CHART_STAGE), GREEN);

    let mut other = offscreen(1_920, 1_080);
    let text = MenuText::new(&other);
    other
        .restore(skin_model::ScreenKind::Play, &installation)
        .unwrap();
    assert_eq!(installation.loading().chart_images(), None);
    let p = loading(&mut other, &text, &frame(1));
    assert_eq!(at(&p, CHART_STAGE), BLACK);
    assert_eq!(at(&p, NO_BACK_MARK), BLACK);
}

#[test]
fn another_renderers_publication_never_draws_here() {
    let dir = tempfile::tempdir().unwrap();
    let chart = chart();
    let mut r1 = offscreen(1_920, 1_080);
    let (b, _) = bundle(&r1, dir.path(), &chart_look());
    install(&mut r1, &b, 1);
    let stage = picture(ChartImage::Stage, b.side(), [64, 64], GREEN);
    r1.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
        .unwrap();
    let installation = r1.installation(skin_model::ScreenKind::Play).unwrap();

    let mut r2 = offscreen(1_920, 1_080);
    let text2 = MenuText::new(&r2);
    r2.restore(skin_model::ScreenKind::Play, &installation)
        .unwrap();
    r1.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
        .unwrap();
    let ctx = context(&GAUGES, false);
    let token = r1.stage(&b, &attempt(&r1, &chart, &ctx), 2).unwrap();
    r1.commit(token).unwrap();
    assert!(
        installation.loading().chart_images().is_some(),
        "the shared copy is R1's"
    );
    let p = loading(&mut r2, &text2, &frame(1));
    for rect in [CHART_STAGE, BACK_MARK, NO_BACK_MARK] {
        assert_eq!(at(&p, rect), BLACK, "{rect:?}: R1's table in R2's frame");
    }
    let text1 = MenuText::new(&r1);
    let p = loading(&mut r1, &text1, &frame(1));
    assert_eq!(at(&p, CHART_STAGE), GREEN);
}

#[test]
fn no_chart_layer_publishes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let none = r.publish_chart_images(ChartTarget::Committed, [None, None, None]);
    assert!(matches!(none, Err(RenderError::NoChartLayer)), "{none:?}");
    let (b, _) = bundle(&r, dir.path(), &Look::left([255, 0, 0, 255]));
    assert_eq!(b.chart_layer(), None);
    install(&mut r, &b, 1);
    let none = r.publish_chart_images(ChartTarget::Committed, [None, None, None]);
    assert!(matches!(none, Err(RenderError::NoChartLayer)), "{none:?}");
    let _ = ChartTable::ABSENT;
}

#[test]
fn an_invalidation_makes_the_images_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let chart = chart();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (b, _) = bundle(&r, dir.path(), &chart_look());
    install(&mut r, &b, 1);
    let side = b.side();
    let stage = picture(ChartImage::Stage, side, [640, 480], GREEN);
    let back = picture(ChartImage::Back, side, [512, 384], BLUE);
    r.publish_chart_images(ChartTarget::Committed, [Some(&stage), Some(&back), None])
        .unwrap();
    let p = loading(&mut r, &text, &frame(1));
    assert_eq!(at(&p, CHART_BACK), BLUE);

    r.invalidate_chart_images();
    let installation = r.installation(skin_model::ScreenKind::Play).unwrap();
    assert_eq!(installation.loading().chart_images(), None);
    let p = loading(&mut r, &text, &frame(2));
    for rect in [CHART_STAGE, CHART_BACK, BACK_MARK, NO_BACK_MARK] {
        assert_eq!(at(&p, rect), BLACK, "{rect:?}: unavailable");
    }
    let ctx = context(&GAUGES, false);
    let token = r.stage(&b, &attempt(&r, &chart, &ctx), 2).unwrap();
    r.commit(token).unwrap();
    let p = play_frame(&mut r);
    assert_eq!(at(&p, CHART_STAGE), BLACK, "absent in the attempt");
    assert_eq!(at(&p, CHART_BACK), BLACK);
    assert_eq!(at(&p, NO_BACK_MARK), RED);
}

fn layerless(r: &render::Renderer, dir: &std::path::Path, look: &Look) -> Arc<SkinBundle> {
    let mut skin = decl_support::skin(dir, look);
    skin.without_chart_layer();
    let atlas = skin
        .atlas(skin_model::Variant::Lo, r.atlas_limits(), &|| false)
        .unwrap();
    let clips = ClipTable::new(look.clip.into_iter().collect()).unwrap();
    Arc::new(SkinBundle::new(Arc::new(skin), atlas, clips, skin_model::Side::Left).unwrap())
}

#[test]
fn an_absent_table_needs_no_chart_layer() {
    let dir = tempfile::tempdir().unwrap();
    let chart = chart();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let b = layerless(&r, dir.path(), &chart_look());
    assert_eq!(b.chart_layer(), None);
    install(&mut r, &b, 1);
    let p = loading(&mut r, &text, &frame(1));
    assert_eq!(at(&p, NO_BACK_MARK), BLACK, "unavailable before");

    let table = r.publish_chart_absent(ChartTarget::Committed).unwrap();
    assert!(!table.present(ChartImage::Stage) && !table.present(ChartImage::Back));
    let p = loading(&mut r, &text, &frame(1));
    assert_eq!(at(&p, NO_BACK_MARK), RED);
    assert_eq!(at(&p, BACK_MARK), BLACK);
    assert_eq!(at(&p, CHART_STAGE), BLACK);
    let ctx = context(&GAUGES, false);
    let token = r.stage(&b, &attempt(&r, &chart, &ctx), 2).unwrap();
    r.commit(token).unwrap();
    let p = play_frame(&mut r);
    assert_eq!(at(&p, NO_BACK_MARK), RED, "and in the attempt");

    let back = picture(ChartImage::Back, 2_048, [64, 64], BLUE);
    let e = r
        .publish_chart_images(ChartTarget::Committed, [None, Some(&back), None])
        .unwrap_err();
    assert!(matches!(e, RenderError::NoChartLayer), "{e:?}");
    assert_eq!(e.chart_outcome(), ChartOutcome::NoTarget);
    let mut bare = offscreen(1_920, 1_080);
    assert!(matches!(
        bare.publish_chart_absent(ChartTarget::Committed),
        Err(RenderError::NoChartLayer)
    ));
}

fn other_look() -> Look {
    Look {
        chart: true,
        ..Look::left([0, 0, 255, 255])
    }
}

#[test]
fn a_staged_array_takes_its_images_at_its_commit() {
    let dir = tempfile::tempdir().unwrap();
    let other_dir = tempfile::tempdir().unwrap();
    let chart = chart();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (b, _) = bundle(&r, dir.path(), &chart_look());
    install(&mut r, &b, 1);
    let stage = picture(ChartImage::Stage, b.side(), [640, 480], GREEN);
    r.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
        .unwrap();
    let ctx = context(&GAUGES, false);

    let (b2, _) = bundle(&r, other_dir.path(), &other_look());
    assert_ne!(b2.atlas_id(), b.atlas_id());
    let back = picture(ChartImage::Back, b2.side(), [512, 384], RED);
    let outgoing = r.chart_key().unwrap();
    let token = r.stage(&b2, &attempt(&r, &chart, &ctx), 2).unwrap();
    let table = r
        .publish_chart_images(ChartTarget::Staged(token), [None, Some(&back), None])
        .unwrap();
    assert!(table.present(ChartImage::Back) && !table.present(ChartImage::Stage));
    let p = loading(&mut r, &text, &frame(1));
    assert_eq!(at(&p, CHART_STAGE), GREEN);
    assert_eq!(at(&p, CHART_BACK), BLACK);
    r.commit(token).unwrap();
    let incoming = r.installation(skin_model::ScreenKind::Play).unwrap();
    let key = incoming.loading().chart_images().unwrap().key().unwrap();
    assert_eq!(Some(key), r.chart_key());
    assert_eq!(key.renderer, outgoing.renderer);
    assert_eq!(key.installation, incoming.loading().id());
    assert_ne!(key.installation, outgoing.installation);
    assert_eq!(key.atlas, b2.atlas_id().0);
    assert_eq!(key.generation, outgoing.generation + 1);
    let p = play_frame(&mut r);
    assert_eq!(at(&p, CHART_BACK), RED, "the staged image after the commit");
    assert_eq!(at(&p, CHART_STAGE), BLACK);
    assert_eq!(at(&p, BACK_MARK), BLUE);
    assert_eq!(at(&p, NO_BACK_MARK), BLACK);

    let (b3, _) = bundle(&r, dir.path(), &chart_look());
    let token = r.stage(&b3, &attempt(&r, &chart, &ctx), 3).unwrap();
    let green = picture(ChartImage::Stage, b3.side(), [64, 64], GREEN);
    r.publish_chart_images(ChartTarget::Staged(token), [Some(&green), None, None])
        .unwrap();
    r.discard();
    let e = r
        .publish_chart_images(ChartTarget::Staged(token), [Some(&green), None, None])
        .unwrap_err();
    assert!(matches!(e, RenderError::ChartChanged), "{e:?}");
    let newer = r.stage(&b3, &attempt(&r, &chart, &ctx), 4).unwrap();
    let e = r
        .publish_chart_images(ChartTarget::Staged(token), [Some(&green), None, None])
        .unwrap_err();
    assert!(
        matches!(e, RenderError::ChartChanged),
        "an older token: {e:?}"
    );
    assert_eq!(e.chart_outcome(), ChartOutcome::Unavailable);
    r.commit(newer).unwrap();
    let p = play_frame(&mut r);
    assert_eq!(
        at(&p, CHART_STAGE),
        BLACK,
        "nothing of the discarded staging"
    );
    assert_eq!(at(&p, NO_BACK_MARK), RED);

    let (b4, _) = bundle(&r, other_dir.path(), &other_look());
    let token = r.stage(&b4, &attempt(&r, &chart, &ctx), 5).unwrap();
    r.publish_chart_absent(ChartTarget::Staged(token)).unwrap();
    r.commit(token).unwrap();
    let p = play_frame(&mut r);
    assert_eq!(at(&p, NO_BACK_MARK), BLUE);
}

#[test]
fn staged_chart_images_draw_before_the_commit_and_move_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let other_dir = tempfile::tempdir().unwrap();
    let chart = chart();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (b, _) = bundle(&r, dir.path(), &chart_look());
    install(&mut r, &b, 1);
    let stage = picture(ChartImage::Stage, b.side(), [640, 480], GREEN);
    r.publish_chart_images(ChartTarget::Committed, [Some(&stage), None, None])
        .unwrap();
    let ctx = context(&GAUGES, false);
    let staged = |r: &mut render::Renderer, on: LoadingOn| {
        let t = r
            .loading_frame_on(on, &frame(1), Some(&text))
            .unwrap()
            .unwrap();
        assert!(t.presented());
        read_back(r)
    };

    let (b2, _) = bundle(&r, other_dir.path(), &other_look());
    let back = picture(ChartImage::Back, b2.side(), [512, 384], RED);
    let token = r.stage(&b2, &attempt(&r, &chart, &ctx), 2).unwrap();
    let on = LoadingOn::Staged(token);
    let p = staged(&mut r, on);
    assert_eq!(
        at(&p, CHART_BACK),
        BLACK,
        "unavailable before its publication"
    );
    assert_eq!(at(&p, CHART_STAGE), BLACK, "never the committed one's");
    let table = r
        .publish_chart_images(ChartTarget::Staged(token), [None, Some(&back), None])
        .unwrap();
    let p = staged(&mut r, on);
    assert_eq!(at(&p, CHART_BACK), RED);
    assert_eq!(at(&p, CHART_STAGE), BLACK);
    assert_eq!(at(&p, BACK_MARK), BLUE);
    let p = loading(&mut r, &text, &frame(1));
    assert_eq!(
        at(&p, CHART_STAGE),
        GREEN,
        "the installed frames keep theirs"
    );
    assert_eq!(at(&p, CHART_BACK), BLACK);
    r.commit(token).unwrap();
    assert!(table.key().is_some());
    assert_eq!(table.key(), r.chart_key(), "keyed to the staging");
    let p = loading(&mut r, &text, &frame(1));
    assert_eq!(at(&p, CHART_BACK), RED, "moved with the commit");
    assert_eq!(at(&p, CHART_STAGE), BLACK);
    assert_eq!(at(&p, BACK_MARK), BLUE);

    let (b3, _) = bundle(&r, dir.path(), &chart_look());
    let token = r.stage(&b3, &attempt(&r, &chart, &ctx), 3).unwrap();
    let on = LoadingOn::Staged(token);
    r.publish_chart_absent(ChartTarget::Staged(token)).unwrap();
    let p = staged(&mut r, on);
    assert_eq!(at(&p, NO_BACK_MARK), RED);
    assert_eq!(at(&p, CHART_BACK), BLACK);
    r.invalidate_chart_images();
    let p = staged(&mut r, on);
    assert_eq!(at(&p, NO_BACK_MARK), BLACK);
}

#[test]
fn the_chart_layer_is_charged() {
    let dir = tempfile::tempdir().unwrap();
    let r = offscreen(1_920, 1_080);
    let (b, _) = bundle(&r, dir.path(), &chart_look());
    let side = u64::from(b.side());
    let page = side * side;
    let (_, plain) = {
        let d = tempfile::tempdir().unwrap();
        let (p, _) = bundle(&r, d.path(), &Look::left([255, 0, 0, 255]));
        (d, p)
    };
    assert_eq!(b.side(), 2_048, "a chart layer sets the least side");
    let pages = (plain.atlas_texels() / (u64::from(plain.side()) * u64::from(plain.side()))) - 1;
    assert_eq!(b.atlas_texels(), (pages + 1 + 1) * page);
}
