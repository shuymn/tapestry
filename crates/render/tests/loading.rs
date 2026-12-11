mod common;
mod decl_support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use bms_model::{Chart, ChartBuilder, TimeUs};
use common::{GAUGES, attempt, context, input, install, loading, offscreen, read_back, view};
use decl_support::{
    ANIMATION, ARTIST, BACKGROUND, FULL_TITLE, GENRE, Look, TITLE, WHEN_MARK, WHEN_SLOT, bundle,
};
use render::text::MenuText;
use render::{
    AttemptInput, CommitError, FrameInput, Gpu, Installation, LoadingFrame, LoadingOn,
    LoadingTextError, PlaySkin, PreparedToken, RenderError, Renderer, SkinBundle, SkinError,
    Sprite, SpriteBatch,
};
use skin_model::{
    BuildError, ScreenKind, TextField, TextImage, TextSlots, TextTable, TextTableError,
};

const BLACK: [u8; 3] = [0; 3];
const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const MS: i64 = 1_000;

fn chart() -> Chart {
    ChartBuilder::new(120_000).build().unwrap()
}

fn at(pixels: &[u8], rect: [i32; 4]) -> [u8; 3] {
    let [x, y, w, h] = rect.map(|v| u32::try_from(v).unwrap());
    common::rgb_at(pixels, 1_920, (x + w / 2, y + h / 2))
}

const fn right(rect: [i32; 4], dx: i32) -> [i32; 4] {
    [rect[0] + dx, rect[1], rect[2], rect[3]]
}

fn frame_at(lifetime: u64, now: i64) -> LoadingFrame<'static> {
    common::loading_frame(lifetime, TimeUs(now * MS), TimeUs(0))
}

fn loader() -> Look {
    Look {
        loading: true,
        ..Look::left([255, 0, 0, 255])
    }
}

fn stage(
    r: &mut Renderer,
    b: &Arc<SkinBundle>,
    chart: &Chart,
    request: u64,
) -> Result<PreparedToken, RenderError> {
    let ctx = context(&GAUGES, false);
    let a = attempt(r, chart, &ctx);
    r.stage(b, &a, request)
}

#[test]
fn a_loading_animation_advances_while_the_load_stalls() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (a, _) = bundle(&r, dir.path(), &loader());
    install(&mut r, &a, 1);
    let first = loading(&mut r, &text, &frame_at(1, 0));
    assert_eq!(at(&first, BACKGROUND), RED);
    assert_eq!(at(&first, ANIMATION), RED);
    assert_eq!(at(&first, WHEN_MARK), RED);
    assert_eq!(common::rgb_at(&first, 1_920, (480, 540)), BLACK);
    for k in 1..=3 {
        let p = loading(&mut r, &text, &frame_at(1, 200 * k));
        let dx = i32::try_from(200 * k).unwrap();
        assert_eq!(at(&p, ANIMATION), BLACK, "{k}: moved off its start");
        assert_eq!(at(&p, right(ANIMATION, dx)), RED, "{k}: moved {dx}");
        assert_eq!(at(&p, BACKGROUND), RED, "{k}");
    }
}

#[test]
fn the_simple_skins_loading_frame_is_unchanged() {
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let p = loading(&mut r, &text, &frame_at(1, 0));
    let px = |x, y| common::rgb_at(&p, 1_920, (x, y));
    assert_eq!(px(208, 500), [18, 10, 10]);
    assert_eq!(px(288, 500), [10, 10, 13]);
    assert_eq!(px(400, 880), [255, 51, 51]);
    assert_eq!(px(400, 1_012), [31, 31, 31]);
    assert_eq!(px(1_500, 500), BLACK);
    assert_eq!(px(80, 500), BLACK);
}

fn square_lines(r: &Renderer) -> MenuText {
    let mut fonts = render::text::Fonts::runtime().unwrap();
    let square = render::text::TextBlock::new(
        &mut fonts,
        "■",
        render::text::TextStyle {
            left: 1_300.0,
            top: 300.0,
            size: 200.0,
            color: [255, 255, 255, 255],
        },
    );
    let mut text = MenuText::new(r);
    text.prepare(r, &mut fonts, &[&square]).unwrap();
    text
}

fn lines_lit(pixels: &[u8]) -> usize {
    (250..650)
        .flat_map(|y| (1_250..1_650).map(move |x| (x, y)))
        .filter(|&p| common::rgb_at(pixels, 1_920, p).iter().all(|&c| c > 200))
        .count()
}

#[test]
fn the_loads_lines_draw_only_over_the_simple_skin() {
    let chart = chart();
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = square_lines(&r);
    assert!(r.loading_lines(LoadingOn::Installed));
    let simple = loading(&mut r, &text, &frame_at(1, 0));
    assert!(lines_lit(&simple) > 1_000, "the simple skin's lines");

    let (a, _) = bundle(&r, dir.path(), &loader());
    install(&mut r, &a, 1);
    assert!(!r.loading_lines(LoadingOn::Installed));
    let installed = loading(&mut r, &text, &frame_at(1, 16));
    assert_eq!(at(&installed, BACKGROUND), RED, "the skin drew");
    assert_eq!(lines_lit(&installed), 0, "no lines over the installed skin");

    let (b, _) = bundle(&r, dir.path(), &loader());
    let token = stage(&mut r, &b, &chart, 2).unwrap();
    let on = LoadingOn::Staged(token);
    assert!(!r.loading_lines(on));
    let t = r
        .loading_frame_on(on, &frame_at(1, 32), Some(&text))
        .unwrap()
        .unwrap();
    assert!(t.presented());
    let staged = read_back(&r);
    assert_eq!(at(&staged, BACKGROUND), RED, "the staging drew");
    assert_eq!(lines_lit(&staged), 0, "no lines over the staged skin");
}

struct Refusing {
    refuse: Arc<std::sync::atomic::AtomicBool>,
    builds: Arc<AtomicU32>,
}

impl PlaySkin for Refusing {
    fn prepare(&mut self, _: &Gpu, _: &AttemptInput<'_>) -> Result<(), SkinError> {
        Ok(())
    }

    fn build(&mut self, _: &FrameInput<'_>, _: &mut SpriteBatch) -> Result<(), BuildError> {
        Ok(())
    }

    fn build_loading(
        &mut self,
        _: &LoadingFrame<'_>,
        out: &mut SpriteBatch,
    ) -> Result<(), BuildError> {
        self.builds.fetch_add(1, Ordering::SeqCst);
        out.push(
            render::Blend::Alpha,
            Sprite {
                rect: [0.0, 0.0, 960.0, 1_080.0],
                uv: render::solid_uv(),
                color: [0.0, 1.0, 0.0, 1.0],
                ..Sprite::default()
            },
        );
        if self.refuse.load(Ordering::SeqCst) {
            return Err(BuildError::InvalidReadouts);
        }
        Ok(())
    }
}

#[test]
fn a_refused_loading_frame_submits_nothing() {
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let refuse = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let builds = Arc::new(AtomicU32::new(0));
    r.set_skin(Box::new(Refusing {
        refuse: Arc::clone(&refuse),
        builds: Arc::clone(&builds),
    }))
    .unwrap();
    let p = loading(&mut r, &text, &frame_at(1, 0));
    assert_eq!(common::rgb_at(&p, 1_920, (480, 540)), GREEN);
    r.menu_frame(|_| {}, &text).unwrap();
    assert_eq!(common::rgb_at(&read_back(&r), 1_920, (480, 540)), BLACK);
    refuse.store(true, Ordering::SeqCst);
    let refused = r.loading_frame(&frame_at(1, 16), Some(&text)).unwrap();
    assert_eq!(refused, Err(BuildError::InvalidReadouts));
    assert_eq!(r.loading_refused(1), Some(BuildError::InvalidReadouts));
    assert_eq!(common::rgb_at(&read_back(&r), 1_920, (480, 540)), BLACK);
    assert_eq!(builds.load(Ordering::SeqCst), 2);
    refuse.store(false, Ordering::SeqCst);
    let again = r.loading_frame(&frame_at(1, 32), Some(&text)).unwrap();
    assert_eq!(again, Err(BuildError::InvalidReadouts));
    assert_eq!(builds.load(Ordering::SeqCst), 2, "not built again");
    let p = loading(&mut r, &text, &frame_at(2, 48));
    assert_eq!(builds.load(Ordering::SeqCst), 3);
    assert_eq!(r.loading_refused(2), None);
    assert_eq!(common::rgb_at(&p, 1_920, (480, 540)), GREEN);
}

#[test]
fn a_new_lifetime_draws_after_a_refused_one() {
    let chart = chart();
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (a, _) = bundle(&r, dir.path(), &loader());
    let token = stage(&mut r, &a, &chart, 1).unwrap();
    r.commit(token).unwrap();
    let attempt = r.memory().attempt;
    let mut bad = frame_at(1, 0);
    bad.covers.cover_enabled = true;
    bad.covers.cover = 100;
    assert_eq!(
        r.loading_frame(&bad, Some(&text)).unwrap(),
        Err(BuildError::InvalidReadouts)
    );
    let presentation = r.installation(ScreenKind::Play).unwrap().loading().clone();
    assert_eq!(presentation.refused(), Some(BuildError::InvalidReadouts));
    let token = stage(&mut r, &a, &chart, 2).unwrap();
    r.commit(token).unwrap();
    assert_eq!(
        r.loading_frame(&frame_at(1, 16), Some(&text)).unwrap(),
        Err(BuildError::InvalidReadouts),
        "the same lifetime and installation stay refused"
    );
    let p = loading(&mut r, &text, &frame_at(2, 32));
    assert_eq!(presentation.refused(), None);
    assert_eq!(presentation.lifetime(), Some(2));
    assert_eq!(at(&p, BACKGROUND), RED);
    assert_eq!(r.memory().attempt, attempt);
    let v = view(0, 0);
    r.frame(&input(&v, TimeUs(0), TimeUs(0), &[])).unwrap();
    assert_eq!(common::rgb_at(&read_back(&r), 1_920, (480, 540)), RED);
}

#[test]
fn when_starts_follow_the_installation_and_the_lifetime() {
    let chart = chart();
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (a, _) = bundle(&r, dir.path(), &loader());
    install(&mut r, &a, 1);
    let start = |r: &Renderer| {
        r.installation(ScreenKind::Play)
            .unwrap()
            .loading()
            .timer(WHEN_SLOT)
    };
    loading(&mut r, &text, &frame_at(1, 100));
    assert_eq!(start(&r), Some(TimeUs(100 * MS)));
    let token = stage(&mut r, &a, &chart, 2).unwrap();
    r.commit(token).unwrap();
    loading(&mut r, &text, &frame_at(1, 200));
    assert_eq!(start(&r), Some(TimeUs(100 * MS)), "the same bundle staged");

    let kept = r.installation(ScreenKind::Play).unwrap();
    drop(r);
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    r.restore(ScreenKind::Play, &kept).unwrap();
    assert!(
        r.installation(ScreenKind::Play)
            .unwrap()
            .loading()
            .same(kept.loading())
    );
    loading(&mut r, &text, &frame_at(1, 300));
    assert_eq!(start(&r), Some(TimeUs(100 * MS)), "restored");

    let (b, _) = bundle(
        &r,
        dir.path(),
        &Look {
            loading: true,
            ..Look::left([0, 255, 0, 255])
        },
    );
    install(&mut r, &b, 3);
    let p = loading(&mut r, &text, &frame_at(1, 400));
    assert_eq!(start(&r), Some(TimeUs(400 * MS)), "another bundle");
    assert_eq!(at(&p, BACKGROUND), GREEN);
    loading(&mut r, &text, &frame_at(2, 500));
    assert_eq!(start(&r), Some(TimeUs(500 * MS)), "a new lifetime");
}

#[test]
fn installations_and_attempts_keep_the_newer_request() {
    let chart = chart();
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let (a, _) = bundle(&r, dir.path(), &loader());
    let (b, _) = bundle(&r, dir.path(), &Look::left([0, 255, 0, 255]));
    let selection = r.install(ScreenKind::Play, &a, 5).unwrap();
    let play = stage(&mut r, &a, &chart, 6).unwrap();
    assert_eq!(
        r.commit(selection),
        Err(CommitError::Request {
            staged: 6,
            asked: 5
        })
    );
    let stale = r.install(ScreenKind::Play, &b, 4).unwrap_err();
    assert!(
        matches!(
            stale,
            RenderError::Superseded {
                request: 4,
                newer: 6
            }
        ),
        "{stale:?}"
    );
    assert!(stale.is_refusal());
    assert_eq!(r.staged(), Some(play));
    r.commit(play).unwrap();
    assert!(Arc::ptr_eq(r.installed(ScreenKind::Play).unwrap(), &a));
    assert!(matches!(
        r.install(ScreenKind::Play, &b, 5),
        Err(RenderError::Superseded {
            request: 5,
            newer: 6
        })
    ));
    assert_eq!(
        r.commit(selection),
        Err(CommitError::Superseded {
            committed: 6,
            asked: 5
        })
    );
    assert!(Arc::ptr_eq(r.installed(ScreenKind::Play).unwrap(), &a));
    let token = r.install(ScreenKind::Play, &b, 7).unwrap();
    r.commit(token).unwrap();
    assert!(Arc::ptr_eq(r.installed(ScreenKind::Play).unwrap(), &b));
    stage(&mut r, &a, &chart, 9).unwrap();
    r.discard();
    assert!(matches!(
        r.install(ScreenKind::Play, &a, 8),
        Err(RenderError::Superseded {
            request: 8,
            newer: 9
        })
    ));
    let (refusing, text) = bundle(
        &r,
        dir.path(),
        &Look {
            text: true,
            ..Look::left([0, 0, 255, 255])
        },
    );
    text.unwrap().refuse.store(true, Ordering::SeqCst);
    assert!(stage(&mut r, &refusing, &chart, 11).is_err());
    assert!(matches!(
        r.install(ScreenKind::Play, &a, 10),
        Err(RenderError::Superseded {
            request: 10,
            newer: 11
        })
    ));
    assert!(Arc::ptr_eq(r.installed(ScreenKind::Play).unwrap(), &b));
}

#[test]
fn a_failed_replacement_keeps_the_old_loading_frames() {
    let chart = chart();
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (a, _) = bundle(&r, dir.path(), &loader());
    install(&mut r, &a, 1);
    loading(&mut r, &text, &frame_at(1, 0));
    let before = r.installation(ScreenKind::Play).unwrap();
    let look = Look {
        text: true,
        loading: true,
        ..Look::left([0, 255, 0, 255])
    };
    let (b, producer) = bundle(&r, dir.path(), &look);
    producer.unwrap().refuse.store(true, Ordering::SeqCst);
    assert!(stage(&mut r, &b, &chart, 2).unwrap_err().is_refusal());
    assert!(r.staged().is_none());
    let p = loading(&mut r, &text, &frame_at(1, 100));
    assert_eq!(at(&p, BACKGROUND), RED);
    assert_eq!(at(&p, right(ANIMATION, 100)), RED);
    let after = r.installation(ScreenKind::Play).unwrap();
    assert!(Arc::ptr_eq(after.bundle(), &a));
    assert!(after.loading().same(before.loading()));
}

#[test]
fn installed_text_never_passes_to_the_next_lifetime() {
    const TEXT: [i32; 4] = [1_000, 500, 100, 100];
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (a, producer) = bundle(
        &r,
        dir.path(),
        &Look {
            text: true,
            text_on_screen: true,
            ..loader()
        },
    );
    assert!(producer.is_some());
    let uv = a.uvs().get(0).unwrap();
    let lines = || {
        let mut slots = vec![None; a.skin().text_slots()];
        *slots.first_mut().unwrap() = TextImage::new(uv, [0.0, 0.0, 1.0, 1.0], 1.0);
        TextTable::new(slots)
    };
    install(&mut r, &a, 1);
    let key = r.loading_text_key().unwrap();
    assert_eq!(at(&loading(&mut r, &text, &frame_at(1, 0)), TEXT), BLACK);
    r.install_loading_text(key, TextSlots::ALL, &lines())
        .unwrap();
    assert_eq!(at(&loading(&mut r, &text, &frame_at(1, 100)), TEXT), RED);
    r.enter_loading(2);
    r.install_loading_text(key, TextSlots::ALL, &lines())
        .unwrap();
    r.enter_loading(3);
    let p = loading(&mut r, &text, &frame_at(3, 200));
    assert_eq!(at(&p, TEXT), BLACK);
    assert_eq!(at(&p, BACKGROUND), RED);
}

#[test]
fn loading_text_installs_only_for_its_installation() {
    let chart = chart();
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let lines = |b: &SkinBundle| TextTable::new(vec![None; b.skin().text_slots()]);
    let (a, _) = bundle(
        &r,
        dir.path(),
        &Look {
            text: true,
            ..loader()
        },
    );
    let green = Look {
        text: true,
        ..Look::left([0, 255, 0, 255])
    };
    let (b, _) = bundle(&r, dir.path(), &green);
    assert_eq!(r.loading_text_key(), None);
    install(&mut r, &a, 1);
    let key = r.loading_text_key().unwrap();
    r.install_loading_text(key, TextSlots::ALL, &lines(&a))
        .unwrap();
    assert_eq!(
        r.install_loading_text(key, TextSlots::ALL, &TextTable::new(Vec::new())),
        Err(LoadingTextError::Table(TextTableError::Len {
            expected: a.skin().text_slots(),
            got: 0
        }))
    );
    let play = stage(&mut r, &a, &chart, 2).unwrap();
    r.commit(play).unwrap();
    assert_eq!(r.loading_text_key(), Some(key));
    let selection = r.install(ScreenKind::Play, &b, 3).unwrap();
    assert_eq!(r.loading_text_key(), Some(key));
    r.commit(selection).unwrap();
    assert_eq!(
        r.install_loading_text(key, TextSlots::ALL, &lines(&b)),
        Err(LoadingTextError::Stale)
    );
    let fresh = r.loading_text_key().unwrap();
    r.install_loading_text(fresh, TextSlots::ALL, &lines(&b))
        .unwrap();
    let installation = r.installation(ScreenKind::Play).unwrap();
    r.restore(ScreenKind::Play, &installation).unwrap();
    assert_eq!(
        r.install_loading_text(fresh, TextSlots::ALL, &lines(&b)),
        Err(LoadingTextError::Stale)
    );
    let restored = r.loading_text_key().unwrap();
    let mut other = offscreen(1_920, 1_080);
    other.restore(ScreenKind::Play, &installation).unwrap();
    assert_eq!(
        other.install_loading_text(restored, TextSlots::ALL, &lines(&b)),
        Err(LoadingTextError::Stale)
    );
    let elsewhere = other.loading_text_key().unwrap();
    other
        .install_loading_text(elsewhere, TextSlots::ALL, &lines(&b))
        .unwrap();
}

#[test]
fn loading_frames_follow_resize_and_minimize() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (a, _) = bundle(&r, dir.path(), &loader());
    install(&mut r, &a, 1);
    r.resize(960, 540);
    let timing = r
        .loading_frame(&frame_at(1, 0), Some(&text))
        .unwrap()
        .unwrap();
    assert!(timing.presented());
    let p = read_back(&r);
    assert_eq!(common::rgb_at(&p, 960, (25, 475)), RED);
    assert_eq!(common::rgb_at(&p, 960, (25, 425)), BLACK);
    r.resize(0, 0);
    let timing = r
        .loading_frame(&frame_at(1, 16), Some(&text))
        .unwrap()
        .unwrap();
    assert_eq!(timing.outcome, render::FrameOutcome::Invisible, "minimized");
    assert!(timing.sprites > 0, "built while minimized");
    r.resize(1_920, 1_080);
    let p = loading(&mut r, &text, &frame_at(1, 32));
    assert_eq!(at(&p, BACKGROUND), RED);
}

#[test]
fn a_staged_loading_frame_follows_a_resize() {
    let chart = chart();
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (a, _) = bundle(
        &r,
        dir.path(),
        &Look {
            loading: true,
            ..Look::left([0, 0, 255, 255])
        },
    );
    let (b, _) = bundle(&r, dir.path(), &loader());
    install(&mut r, &a, 1);
    let token = stage(&mut r, &b, &chart, 2).unwrap();
    let on = LoadingOn::Staged(token);
    let p = {
        let t = r
            .loading_frame_on(on, &frame_at(1, 0), Some(&text))
            .unwrap()
            .unwrap();
        assert!(t.presented());
        read_back(&r)
    };
    assert_eq!(
        at(&p, BACKGROUND),
        RED,
        "drawn staged, not the installed blue"
    );
    r.resize(960, 720);
    let t = r
        .loading_frame_on(on, &frame_at(1, 16), Some(&text))
        .unwrap()
        .unwrap();
    assert!(t.presented());
    let p = read_back(&r);
    assert_eq!(common::rgb_at(&p, 960, (25, 565)), RED);
    assert_eq!(common::rgb_at(&p, 960, (25, 45)), BLACK);
    r.discard();
    assert!(matches!(
        r.loading_frame_on(on, &frame_at(1, 32), Some(&text)),
        Err(RenderError::NotStaged)
    ));
}

#[test]
fn a_replacement_counts_both_presentations() {
    let chart = chart();
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (a, _) = bundle(&r, dir.path(), &loader());
    install(&mut r, &a, 1);
    loading(&mut r, &text, &frame_at(1, 0));
    let kept: Installation = r.installation(ScreenKind::Play).unwrap();
    let installed = r.memory();
    assert_eq!(installed.loading, kept.loading().bytes());
    assert!(installed.loading > 0);
    assert_eq!(installed.staged_loading, 0);

    let same = stage(&mut r, &a, &chart, 2).unwrap();
    assert_eq!(r.memory().staged_loading, 0);
    r.commit(same).unwrap();

    let (b, _) = bundle(&r, dir.path(), &loader());
    let token = r.install(ScreenKind::Play, &b, 3).unwrap();
    let peak = r.memory();
    assert_eq!(peak.loading, kept.loading().bytes());
    assert!(peak.staged_loading > 0);
    assert!(peak.total() >= installed.total() + peak.staged_loading);
    r.commit(token).unwrap();
    let after = r.memory();
    assert_eq!(after.loading, peak.staged_loading);
    assert_eq!(after.staged_loading, 0);
    let fresh = render::LoadingPresentation::new(&b).bytes();
    let runtime = b.skin().prepare_loading(b.scratch()).resident_bytes();
    let size = u64::try_from(size_of::<skin_model::Loading>()).unwrap();
    assert!(
        fresh > runtime && fresh - runtime < size,
        "{fresh} {runtime}"
    );
}

fn chosen<'a>(title: &'a str, artist: &'a str, genre: &'a str) -> skin_model::ChartText<'a> {
    skin_model::ChartText {
        title,
        subtitle: "",
        artist,
        subartist: "",
        genre,
    }
}

fn chart_texts(rgba: [u8; 4]) -> Look {
    Look {
        loading: true,
        chart_text: true,
        ..Look::left(rgba)
    }
}

fn texts(p: &[u8]) -> [[u8; 3]; 4] {
    [TITLE, ARTIST, GENRE, FULL_TITLE].map(|r| at(p, r))
}

#[test]
fn chosen_chart_text_installs_only_where_it_was_prepared() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (a, producer) = bundle(&r, dir.path(), &chart_texts([255, 0, 0, 255]));
    let producer = producer.unwrap();
    let (b, _) = bundle(&r, dir.path(), &chart_texts([0, 255, 0, 255]));
    install(&mut r, &a, 1);
    r.enter_loading(1);
    assert_eq!(r.memory().staged_text, 0);
    let all = TextSlots::field(TextField::Title)
        .with(TextSlots::field(TextField::Artist))
        .with(TextSlots::field(TextField::Genre));
    r.prepare_loading_text(1, 1, all, &chosen("B", "", ""));
    assert_eq!(r.loading_text_in_hand(), Some((1, 1)));
    assert!(r.memory().staged_text > 0);
    assert_eq!(texts(&loading(&mut r, &text, &frame_at(1, 0))), [BLACK; 4]);
    assert_eq!(common::settle_text(&mut r), Ok(true));
    assert_eq!(r.memory().staged_text, 0);
    assert_eq!(
        texts(&loading(&mut r, &text, &frame_at(1, 16))),
        [RED, BLACK, BLACK, RED],
        "the title and the full title, nothing unavailable"
    );
    assert_eq!(*producer.strings.lock().unwrap(), ["B"]);

    r.clear_loading_text(TextSlots::field(TextField::Title));
    assert_eq!(texts(&loading(&mut r, &text, &frame_at(1, 32))), [BLACK; 4]);
    r.prepare_loading_text(1, 2, all, &chosen("B", "b", ""));
    assert_eq!(common::settle_text(&mut r), Ok(true));
    assert_eq!(
        texts(&loading(&mut r, &text, &frame_at(1, 48))),
        [RED, RED, BLACK, RED]
    );
    r.clear_loading_text(TextSlots::field(TextField::Artist));
    assert_eq!(
        texts(&loading(&mut r, &text, &frame_at(1, 64))),
        [RED, BLACK, BLACK, RED],
        "the other slots stay"
    );

    r.prepare_loading_text(1, 3, all, &chosen("B", "b", "g"));
    install(&mut r, &b, 2);
    r.enter_loading(1);
    assert_eq!(common::settle_text(&mut r), Err(LoadingTextError::Stale));
    assert_eq!(r.loading_text_in_hand(), None);
    assert_eq!(texts(&loading(&mut r, &text, &frame_at(1, 80))), [BLACK; 4]);
    r.prepare_loading_text(1, 3, all, &chosen("B", "b", "g"));
    assert_eq!(common::settle_text(&mut r), Ok(true));
    assert_eq!(
        texts(&loading(&mut r, &text, &frame_at(1, 96))),
        [GREEN, GREEN, GREEN, GREEN]
    );
    r.prepare_loading_text(1, 2, all, &chosen("", "", ""));
    assert_eq!(
        common::settle_text(&mut r),
        Err(LoadingTextError::Older {
            installed: 3,
            revision: 2
        })
    );
    r.prepare_loading_text(2, 4, all, &chosen("", "", ""));
    assert_eq!(common::settle_text(&mut r), Err(LoadingTextError::Lifetime));
    assert_eq!(
        texts(&loading(&mut r, &text, &frame_at(1, 112))),
        [GREEN, GREEN, GREEN, GREEN]
    );
}

#[test]
fn staged_chart_text_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let (a, _) = bundle(&r, dir.path(), &chart_texts([255, 0, 0, 255]));
    install(&mut r, &a, 1);
    r.enter_loading(1);
    r.prepare_loading_text(1, 1, TextSlots::ALL, &chosen("B", "b", ""));
    let first = r.memory().staged_text;
    assert!(first > 0);
    r.prepare_loading_text(1, 2, TextSlots::ALL, &chosen("A", "a", ""));
    assert_eq!(common::settle_text(&mut r), Ok(true));
    assert!(r.text_report().upload_bytes > 0);
    r.prepare_loading_text(1, 3, TextSlots::ALL, &chosen("A", "a", ""));
    let one = r.memory();
    assert_eq!(one.staged_text, first);
    assert_eq!(one.text_upload, 0, "hits upload nothing");
    for revision in 4..20 {
        r.prepare_loading_text(1, revision, TextSlots::ALL, &chosen("A", "a", ""));
        assert_eq!(r.memory(), one, "revision {revision}");
    }
    assert_eq!(r.loading_text_in_hand(), Some((1, 19)));
    assert_eq!(common::settle_text(&mut r), Ok(true));
    assert_eq!(r.memory().staged_text, 0);
    assert_eq!(common::settle_text(&mut r), Ok(false));
}

#[test]
fn only_the_named_slots_are_laid_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (a, producer) = bundle(&r, dir.path(), &chart_texts([255, 0, 0, 255]));
    let producer = producer.unwrap();
    install(&mut r, &a, 1);
    r.enter_loading(1);
    let title = TextSlots::field(TextField::Title);
    r.prepare_loading_text(1, 1, title, &chosen("B", "b", "g"));
    assert_eq!(*producer.strings.lock().unwrap(), ["B"]);
    assert_eq!(common::settle_text(&mut r), Ok(true));
    assert_eq!(
        texts(&loading(&mut r, &text, &frame_at(1, 0))),
        [RED, BLACK, BLACK, RED]
    );
}

#[test]
fn loading_text_holders_are_witnessed() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let (a, _) = bundle(&r, dir.path(), &chart_texts([255, 0, 0, 255]));
    install(&mut r, &a, 1);
    r.enter_loading(1);
    let title = TextSlots::field(TextField::Title);
    r.prepare_loading_text(1, 1, title, &chosen("", "", ""));
    let empty = r.memory().staged_text;
    r.prepare_loading_text(1, 1, title, &chosen("B", "", ""));
    let short = r.memory().staged_text;
    let headers = 2 * 2 * size_of::<String>();
    assert!(short - empty >= 4 + headers as u64, "{empty} {short}");
    r.prepare_loading_text(1, 2, title, &chosen("BBBB", "", ""));
    let staged = r.memory();
    assert_eq!(staged.staged_text - short, 2 * 2 * 3);
    assert_eq!(common::settle_text(&mut r), Ok(true));
    let installed = r.memory();
    assert_eq!(installed.staged_text, 0);
    assert!(
        installed.text_cache > staged.text_cache,
        "{installed:?} {staged:?}"
    );
    r.set_skin(Box::new(render::SimpleSkin::new())).unwrap();
    let kept = r.memory().text_cache;
    assert!(kept < installed.text_cache, "the holder kept: {kept}");
    assert!(kept >= staged.text_cache, "the cache shrank: {kept}");
}

struct TextGate {
    looks: u32,
    free: u32,
    current: bool,
}

impl render::UploadGate for TextGate {
    fn past(&mut self) -> bool {
        self.looks += 1;
        self.looks > self.free
    }

    fn current(&mut self, _: render::Payload) -> bool {
        self.current
    }
}

fn text_in_hand(dir: &std::path::Path) -> Renderer {
    let mut r = offscreen(1_920, 1_080);
    let (a, _) = bundle(&r, dir, &chart_texts([255, 0, 0, 255]));
    install(&mut r, &a, 1);
    r.enter_loading(1);
    let all = TextSlots::field(TextField::Title)
        .with(TextSlots::field(TextField::Artist))
        .with(TextSlots::field(TextField::Genre));
    r.prepare_loading_text(1, 1, all, &chosen("Title", "Artist", "Genre"));
    assert_eq!(r.loading_text_in_hand(), Some((1, 1)));
    r
}

#[test]
fn the_gate_is_read_before_each_band_of_the_loading_text() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = text_in_hand(dir.path());
    let mut gate = TextGate {
        looks: 0,
        free: 2,
        current: true,
    };
    let out = r.upload_boundary_within(std::time::Duration::from_secs(60), &mut gate, None);
    assert!(out.text.is_none(), "{:?}", out.text.map(|t| t.result));
    assert!(
        gate.looks >= 2,
        "read before its second band: {}",
        gate.looks
    );
    r.wait_step(std::time::Duration::from_secs(1)).unwrap();
    let out = r.upload_boundary_within(std::time::Duration::from_secs(60), &mut || true, None);
    assert!(out.text.is_none(), "installed after one band");
    assert_eq!(r.loading_text_in_hand(), Some((1, 1)));
    assert_eq!(common::settle_text(&mut r), Ok(true));
}

#[test]
fn a_superseded_loading_text_is_never_installed() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = text_in_hand(dir.path());
    let text = MenuText::new(&r);
    let mut gate = TextGate {
        looks: 0,
        free: 2,
        current: true,
    };
    let _ = r.upload_boundary_within(std::time::Duration::from_secs(60), &mut gate, None);
    r.wait_step(std::time::Duration::from_secs(1)).unwrap();
    let mut gate = TextGate {
        looks: 0,
        free: u32::MAX,
        current: false,
    };
    let done = r
        .upload_boundary_within(std::time::Duration::from_secs(60), &mut gate, None)
        .text
        .expect("ended");
    assert_eq!((done.lifetime, done.revision), (1, 1));
    assert!(
        matches!(
            done.result,
            Err(render::TextFault::Install(LoadingTextError::Stale))
        ),
        "a superseded revision installed: {:?}",
        done.result
    );
    assert_eq!(r.loading_text_in_hand(), None);
    assert_eq!(texts(&loading(&mut r, &text, &frame_at(1, 0))), [BLACK; 4]);
    let mut r = text_in_hand(dir.path());
    let mut gate = TextGate {
        looks: 0,
        free: u32::MAX,
        current: true,
    };
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let done = loop {
        if let Some(done) = r
            .upload_boundary_within(std::time::Duration::from_secs(60), &mut gate, None)
            .text
        {
            break done;
        }
        assert!(std::time::Instant::now() < end, "never ended");
        r.wait_step(std::time::Duration::from_secs(1)).unwrap();
    };
    assert!(done.result.is_ok(), "{:?}", done.result);
}

fn movies_shown(r: &mut Renderer) {
    use skin_model::movie::MovieShow;
    r.video_reserve(0, 64, 64);
    let whole = r.video_write_with(0, 64, 64, |sink, [luma, chroma]| {
        let mut at = 0;
        for (rows, width, value, pitch) in [
            (64, 64, 126_u8, luma),
            (32, 32, 128, chroma),
            (32, 32, 128, chroma),
        ] {
            for _ in 0..rows {
                if !sink(at, &vec![value; width]) {
                    return false;
                }
                at += pitch;
            }
        }
        true
    });
    assert!(whole);
    r.set_loading_movies([
        MovieShow::Frame {
            uv: render::VIDEO_UV,
            layer: 0,
            size: [64, 64],
            bt601: false,
            full: false,
            chroma: skin_model::media::ChromaLocation::Centre,
        },
        MovieShow::Lost,
        MovieShow::Nothing,
        MovieShow::Nothing,
    ]);
}

#[track_caller]
fn assert_movies(p: &[u8], what: &str) {
    let grey = at(p, decl_support::MOVIE_A);
    assert!(
        grey.iter().all(|&c| c.abs_diff(128) <= 3),
        "{what}: the ready movie {grey:?}"
    );
    assert_eq!(
        at(p, decl_support::MOVIE_B),
        BLACK,
        "{what}: the lost movie"
    );
}

#[test]
fn a_retired_screen_s_movies_never_draw_in_the_next_loading_state() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let look = Look {
        movies: true,
        ..loader()
    };
    let (a, _) = bundle(&r, dir.path(), &look);
    install(&mut r, &a, 1);
    let under = loading(&mut r, &text, &frame_at(1, 0));
    let under = [
        at(&under, decl_support::MOVIE_A),
        at(&under, decl_support::MOVIE_B),
    ];
    assert_eq!(under, [RED, RED], "the image under the destinations");
    movies_shown(&mut r);
    assert_movies(&loading(&mut r, &text, &frame_at(1, 10)), "the play's");
    r.retire_movies();
    r.video_reserve(0, 64, 64);
    assert!(r.video_write_with(0, 64, 64, |sink, [luma, chroma]| {
        let mut at = 0;
        for (rows, width, value, pitch) in [
            (64, 64, 235_u8, luma),
            (32, 32, 128, chroma),
            (32, 32, 128, chroma),
        ] {
            for _ in 0..rows {
                if !sink(at, &vec![value; width]) {
                    return false;
                }
                at += pitch;
            }
        }
        true
    }));
    let p = loading(&mut r, &text, &frame_at(2, 0));
    assert_eq!(
        [at(&p, decl_support::MOVIE_A), at(&p, decl_support::MOVIE_B)],
        under,
        "the next play's loading frame"
    );
}

#[test]
fn loading_frames_draw_the_movies_on_either_installation() {
    let chart = chart();
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let look = Look {
        movies: true,
        ..loader()
    };
    let (a, _) = bundle(&r, dir.path(), &look);
    install(&mut r, &a, 1);
    movies_shown(&mut r);
    let p = loading(&mut r, &text, &frame_at(1, 0));
    assert_eq!(at(&p, BACKGROUND), RED);
    assert_movies(&p, "installed");

    let (b, _) = bundle(&r, dir.path(), &look);
    let token = stage(&mut r, &b, &chart, 2).unwrap();
    let t = r
        .loading_frame_on(LoadingOn::Staged(token), &frame_at(3, 0), Some(&text))
        .unwrap()
        .unwrap();
    assert!(t.presented());
    assert_movies(&read_back(&r), "staged");
}

#[test]
fn the_staged_text_follows_the_staging_s_adoption() {
    let chart = chart();
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let (a, _) = bundle(&r, dir.path(), &chart_texts([0, 0, 255, 255]));
    let (b, _) = bundle(&r, dir.path(), &chart_texts([255, 0, 0, 255]));
    install(&mut r, &a, 1);
    r.enter_loading(1);
    let early = loop {
        if let Some(t) = r.stage_early(&b, 2).unwrap() {
            break t;
        }
        let _ = r.upload_boundary();
        r.wait_step(std::time::Duration::from_secs(1)).unwrap();
    };
    r.enter_loading_on(LoadingOn::Staged(early), 1);
    r.prepare_loading_text_on(
        LoadingOn::Staged(early),
        1,
        1,
        TextSlots::ALL,
        &chosen("B", "", ""),
    );
    assert_eq!(r.loading_text_in_hand(), Some((1, 1)));
    let ctx = context(&GAUGES, false);
    assert!(r.adopt_staging(2, 3, &attempt(&r, &chart, &ctx)).unwrap());
    assert_eq!(common::settle_text(&mut r), Ok(true));
    let token = r.staged().expect("the adopted staging");
    assert_eq!(token.request, 3);
    let t = r
        .loading_frame_on(LoadingOn::Staged(token), &frame_at(1, 0), Some(&text))
        .unwrap()
        .unwrap();
    assert!(t.presented());
    assert_eq!(
        texts(&read_back(&r))[0],
        RED,
        "the title drawn on the adopted staging"
    );
}
