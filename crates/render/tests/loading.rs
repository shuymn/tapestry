//! The loading presentation on WARP (design.md "Rendering and Skins",
//! loading state and declarative skin installation): a declarative skin's
//! loading frames drawn from its installation's presentation, animating on
//! the loading clock while the load stalls; the simple skin's loading frame
//! as before; a refused loading frame submitting nothing; the presentation
//! kept by the same bundle's staging and restoration, fresh for another
//! bundle and for a new loading lifetime; chart-independent installation
//! under the attempts' request numbers; a failed replacement leaving the
//! old installation's loading frames; resize and minimize; and the memory
//! a replacement holds.
//!
//! The skins are fixed 1920×1080 canvases on a 1920×1080 target, so canvas
//! pixels are target pixels ([`decl_support`]).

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

/// The RGB at the centre of canvas rect `rect` of a 1920-wide read back.
fn at(pixels: &[u8], rect: [i32; 4]) -> [u8; 3] {
    let [x, y, w, h] = rect.map(|v| u32::try_from(v).unwrap());
    common::rgb_at(pixels, 1_920, (x + w / 2, y + h / 2))
}

/// `rect` moved right by `dx` canvas pixels.
const fn right(rect: [i32; 4], dx: i32) -> [i32; 4] {
    [rect[0] + dx, rect[1], rect[2], rect[3]]
}

/// A loading frame of lifetime `lifetime` at `now` ms on the loading
/// clock, from origin 0.
fn frame_at(lifetime: u64, now: i64) -> LoadingFrame<'static> {
    common::loading_frame(lifetime, TimeUs(now * MS), TimeUs(0))
}

/// Red, with the loading elements.
fn loader() -> Look {
    Look {
        loading: true,
        ..Look::left([255, 0, 0, 255])
    }
}

/// Stages `b` with a fresh attempt for `request`.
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

/// While `now` advances and the load stands still, a declarative skin's
/// loading frames move its `loading`-timed animation (100 canvas pixels
/// per 100 ms) and draw its untimed background and its `when` mark, from
/// the chart-independent installation alone: no attempt is prepared, and
/// the element on the `ready` timer, which loading keeps off, draws
/// nothing. Built from a frozen state, the animation would stay put.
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

/// The simple skin's loading frame draws as it always has, whatever the
/// frame: the scratch lane, a key lane, the judgment line and the gauge's
/// frame in their colours, nothing right of the lanes.
#[test]
fn the_simple_skins_loading_frame_is_unchanged() {
    let mut r = offscreen(1_920, 1_080);
    let text = MenuText::new(&r);
    let p = loading(&mut r, &text, &frame_at(1, 0));
    let px = |x, y| common::rgb_at(&p, 1_920, (x, y));
    // SCRATCH_BG, LANE_BG, JUDGE_LINE and GAUGE_BG as unorm bytes.
    assert_eq!(px(208, 500), [18, 10, 10]);
    assert_eq!(px(288, 500), [10, 10, 13]);
    assert_eq!(px(400, 880), [255, 51, 51]);
    assert_eq!(px(400, 1_012), [31, 31, 31]);
    assert_eq!(px(1_500, 500), BLACK);
    assert_eq!(px(80, 500), BLACK);
}

/// A white square of menu text at (1 300, 300), standing for the load's
/// lines, prepared on `r`.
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

/// How many pixels of the square's area are white: the lines drawn.
fn lines_lit(pixels: &[u8]) -> usize {
    (250..650)
        .flat_map(|y| (1_250..1_650).map(move |x| (x, y)))
        .filter(|&p| common::rgb_at(pixels, 1_920, p).iter().all(|&c| c > 200))
        .count()
}

/// The load's lines draw only over the simple skin's loading frame
/// (design.md "Rendering and Skins", loading state): a declarative skin's
/// frame, installed or staged before its commit, has no text pass, even
/// when the caller hands the lines.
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

/// A loading skin that pushes a green quad over the left half, then
/// refuses while `refuse` is set, counting its builds.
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

/// A loading frame refused after the skin pushed its quad submits nothing
/// (the target keeps the frame before it), and that lifetime's loading
/// frames are refused again without building; the renderer stays usable,
/// and a new lifetime builds and draws again.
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
    // Black the target with a menu frame, then refuse.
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

/// A declarative skin's loading refusal (covers its lanes disagree with)
/// stays with its presentation for the lifetime, the same bundle's
/// staging keeping it, and a new lifetime starts the presentation afresh
/// and draws; the attempt's state is untouched throughout.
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
    // The attempt draws as prepared.
    let v = view(0, 0);
    r.frame(&input(&v, TimeUs(0), TimeUs(0), &[])).unwrap();
    assert_eq!(common::rgb_at(&read_back(&r), 1_920, (480, 540)), RED);
}

/// The `when` timer's start, once its condition held, is kept by the same
/// bundle staged for an attempt and by its installation restored on a
/// renderer built again; another bundle committed starts its own `when`
/// timer at its first frame, and a new lifetime on the same bundle starts
/// it afresh, never at the earlier lifetime's start.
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

    // Restored on another renderer: the very state.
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

    // Another bundle: its own, from its first frame.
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
    // A new lifetime on it: afresh.
    loading(&mut r, &text, &frame_at(2, 500));
    assert_eq!(start(&r), Some(TimeUs(500 * MS)), "a new lifetime");
}

/// A chart-independent installation and an attempt's staging share the
/// request numbers: the newer staging replaces the older, whose commit
/// is refused; once a request is committed, no older one stages or
/// commits; and a staging older than the one staged is refused, keeping
/// it.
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
    // A late selection of an older request installs nothing.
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
    // A discarded staging and a refused one still bound what stages: a
    // late older request never stages after them.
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

/// A replacement refused after its resources were made leaves the
/// installation in use whole: the next loading frame draws from it, its
/// presentation the same.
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

/// Text installed for a loading lifetime stays with it: the next
/// lifetime entered starts without it, though the lifetime it was
/// installed for never drew a frame. The fixture's text element, on the
/// `screen` timer so loading frames draw it, draws its line, the
/// bundle's red image, as a 100 × 100 square at `(1000, 500)`.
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
    // Lifetime 2 gets its own text but never draws; lifetime 3 follows.
    r.enter_loading(2);
    r.install_loading_text(key, TextSlots::ALL, &lines())
        .unwrap();
    r.enter_loading(3);
    let p = loading(&mut r, &text, &frame_at(3, 200));
    assert_eq!(at(&p, TEXT), BLACK);
    assert_eq!(at(&p, BACKGROUND), RED);
}

/// Loading text installs only under the key of the installation in use
/// and the renderer and resources its lines were laid out on: the same
/// bundle's attempt keeps the key, a staging not yet committed changes
/// nothing, and another bundle's commit, a restoration on the same
/// renderer (its resources replaced) and one on another renderer each
/// make the key before stale, which then installs nothing. A table that
/// does not fit the slots is refused as such.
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

/// Loading frames follow the applied target: at 960×540 the background
/// draws at half scale; minimized, a frame is built but not presented;
/// back at full size, it draws there.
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

/// A staging's loading frames draw before its commit and follow a resize:
/// its own staging is projected for the new target, letterboxed for
/// another aspect (the 1920×1080 canvas onto 960×720: half size, 90
/// pixels down), so the red background's centre (50, 950) lands at
/// (25, 565), and the band above the canvas stays black.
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
    // A token no longer staged draws nothing.
    r.discard();
    assert!(matches!(
        r.loading_frame_on(on, &frame_at(1, 32), Some(&text)),
        Err(RenderError::NotStaged)
    ));
}

/// The memory a replacement holds counts both installations' loading
/// presentations, the installed one being the very state the render
/// thread keeps for recovery; a staging of the installed bundle adds no
/// presentation, and after the commit the new one alone remains.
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
    // A presentation counts its runtime, itself included, once: what it
    // adds is the lifetime and its flag, far less than a second runtime.
    let fresh = render::LoadingPresentation::new(&b).bytes();
    let runtime = b.skin().prepare_loading(b.scratch()).resident_bytes();
    let size = u64::try_from(size_of::<skin_model::Loading>()).unwrap();
    assert!(
        fresh > runtime && fresh - runtime < size,
        "{fresh} {runtime}"
    );
}

/// The chosen chart's fields as a skin's text resolves them, an
/// unavailable one empty.
fn chosen<'a>(title: &'a str, artist: &'a str, genre: &'a str) -> skin_model::ChartText<'a> {
    skin_model::ChartText {
        title,
        subtitle: "",
        artist,
        subartist: "",
        genre,
    }
}

/// Red, with the loading elements and the chosen chart's text slots.
fn chart_texts(rgba: [u8; 4]) -> Look {
    Look {
        loading: true,
        chart_text: true,
        ..Look::left(rgba)
    }
}

/// The RGB of the title, artist, genre and full title slots in `p`.
fn texts(p: &[u8]) -> [[u8; 3]; 4] {
    [TITLE, ARTIST, GENRE, FULL_TITLE].map(|r| at(p, r))
}

/// The chosen chart's text prepared between frames waits staged, counted
/// in the memory witness, and installs at the next frame's start only on
/// the installation, lifetime and revision it was prepared for: until
/// then its slots draw nothing; only the fields available draw; text
/// prepared on bundle A is dropped once bundle B was committed in the
/// same lifetime with the same revision; text of another lifetime and an
/// older revision are dropped too. A cleared field's slots and the
/// composite using them draw nothing while the others stay.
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
    // Staged, nothing of it draws yet.
    assert_eq!(texts(&loading(&mut r, &text, &frame_at(1, 0))), [BLACK; 4]);
    assert_eq!(common::settle_text(&mut r), Ok(true));
    assert_eq!(r.memory().staged_text, 0);
    assert_eq!(
        texts(&loading(&mut r, &text, &frame_at(1, 16))),
        [RED, BLACK, BLACK, RED],
        "the title and the full title, nothing unavailable"
    );
    // Laid out by the bundle's producer: the title, and the full title
    // the same line.
    assert_eq!(*producer.strings.lock().unwrap(), ["B"]);

    // The title cleared: its slot and the full title's draw nothing.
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

    // Prepared on A, then B committed within the lifetime: dropped.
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
    // An older revision and another lifetime are dropped.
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

/// Text requested again and again keeps one table staged, the newest,
/// and the memory witness counts it: the same as one request's. Lines
/// placed once are hits from the next request of them on, so the text
/// layer's cache stays and nothing more is uploaded.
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

/// Only the slots asked for are laid out: with the title asked, the
/// title's line (the full title the same line) is the only one, though
/// the chart has an artist and a genre; their slots stay empty.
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

/// The witness counts the slots of the loading text in the uploader's
/// hand with that text, their strings included, and the installed loading
/// lines' holder with the text cache once installed; replacing the skin
/// with `set_skin` lets go of the installed lines' holder, the cache with
/// its published lines staying.
#[test]
fn loading_text_holders_are_witnessed() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = offscreen(1_920, 1_080);
    let (a, _) = bundle(&r, dir.path(), &chart_texts([255, 0, 0, 255]));
    install(&mut r, &a, 1);
    r.enter_loading(1);
    let title = TextSlots::field(TextField::Title);
    // No title: no line, an empty holder.
    r.prepare_loading_text(1, 1, title, &chosen("", "", ""));
    let empty = r.memory().staged_text;
    r.prepare_loading_text(1, 1, title, &chosen("B", "", ""));
    let short = r.memory().staged_text;
    // Two held lines (the title and the full title): their strings, 4
    // bytes, and the list's own storage, each element holding two keys
    // with a string header each.
    let headers = 2 * 2 * size_of::<String>();
    assert!(short - empty >= 4 + headers as u64, "{empty} {short}");
    r.prepare_loading_text(1, 2, title, &chosen("BBBB", "", ""));
    let staged = r.memory();
    // Two slots (the title and the full title), each holding its alias's
    // and its line's string, 3 bytes longer.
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

/// A boundary's gate for the loading text: past from its look after the
/// first `free`, the text in hand current while `current`.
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

/// A renderer in loading lifetime 1 on a bundle with the chosen chart's
/// text slots, three fields of it prepared at revision 1.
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

/// M1, H3 (r2): the loading text is written one band a step, the gate
/// read immediately before each band's write: a gate past from its third
/// look (the boundary's, the first band's write, the second's) writes one
/// band, so once that step has completed the text is still unwritten and
/// a boundary past at once installs nothing; with a free gate it then
/// installs.
// Revert: `write_step` writing every line of its budget without reading
// the gate -> "installed after one band".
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

/// M2: the loading text in hand, its owner's revision moved on after its
/// first band, ends stale at the next boundary and is never installed;
/// the control, current throughout, installs.
// Revert: no revision check in the boundary's loop -> "a superseded
// revision installed".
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
    // The control.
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

/// Writes a grey 64×64 frame (Y 126, U and V 128) into movie slot 0's
/// planes and has the loading frames show it there, and slot 1 lost.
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

/// Asserts the loading frame `p` drew movie 0's grey frame and movie 1
/// black over the red background.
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

/// A screen's movies retired leave nothing of theirs to the next loading
/// state: a play's loading frames draw its ready movie and its lost one
/// black; the play is left (its movies retired) and selection reserves
/// slot 0 for a white clip of its own; the next play's loading frames,
/// before its preparation publishes anything, draw neither selection's
/// clip nor the old loss, only what lies under the destinations.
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

/// Both loading build paths draw the movies' preparation: the skin in
/// use's and a staged skin's loading frames draw a ready movie's frame
/// and a lost movie's opaque black.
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

/// The chosen chart's text prepared on an early staging follows the
/// staging's adoption by the attempt (design.md "Screen Transitions and
/// Loading", adoption): its steps go on under the attempt's request and
/// install into that staging, whose loading frames then draw it.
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
