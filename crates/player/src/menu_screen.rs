//! The select screen as the render thread draws it (design.md "Rendering
//! and Skins"): lines of Japanese text laid out with `render::text` and
//! drawn in the menu pass, over a bar that marks the cursor's line.
//!
//! A [`MenuPage`] comes from the game thread whenever what it shows
//! changes; its lines are laid out and the screen's text prepared then,
//! and every frame in between draws what was prepared. A screen built
//! again after a failure lays out its page again, and so does one whose
//! target changed size, since the text is prepared for the target's
//! pixels. All of it runs on menus, where allocation is allowed.
//!
//! A page with a text caret (the search box with focus) has the caret's
//! area measured as its line is laid out: the IME's composition is
//! underlined there, and the area goes to the window ([`WindowSink`]),
//! which reports it to the IME so its candidate window opens beside the
//! composition.
//!
//! A screen that has a window to tell draws a launch screen until the game
//! sends what to draw ([`Screen::splash`]), and tells the window when a
//! frame was presented: the window stays hidden until then, so the empty
//! window is never seen. With the menu font (the select screen's launch)
//! it is the game's name and version and the step startup is in, fading
//! in from black, holding until what follows it has arrived and fading
//! out again, at least [`SPLASH`] in all ([`Launch`]), and the first page
//! follows it; a screen for plays only draws black, so `tapestry play`
//! starts at once.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use std::time::Duration;

use bms_model::Chart;
use eval::Section;
use game::Preparation;
use render::text::{Fonts, MenuText, TextBlock, TextStyle};
use render::{
    AttemptInput, Blend, CommitError, FrameOutcome, FrameTiming, Installation, LoadingFrame,
    LoadingOn, LoadingTextError, LoadingTextKey, PreparedToken, RenderError, Renderer, SkinBundle,
    Sprite, solid_uv,
};
use skin_model::{BuildError, ChartText, ScreenKind, TextField, TextSlots};

use crate::loading_state::LoadingUpdate;
use crate::loading_text::ChosenChart;
use crate::movie_screen::{Drawn, Holder, MediaHub, MovieSet, ScreenMovies};
use crate::render_side::{Screen, refusal};
use crate::selection_skin::{SelectionDrawn, SelectionLogic, SelectionUpdate, StripText};

/// The size of a line's text, in layout pixels (1920×1080).
pub const TEXT_SIZE: f32 = 30.0;
/// The distance from one line's top to the next.
pub const LINE_STEP: f32 = 42.0;
/// Where the first line's top lies.
const TOP: f32 = 30.0;
/// The left edge of the text.
pub(crate) const LEFT: f32 = 60.0;
/// The lines a page holds: they fill the layout's height.
pub const PAGE_LINES: usize = 24;

/// How a line looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineStyle {
    /// The screen's title and state.
    Title,
    /// The search box.
    Search,
    /// A folder's heading in the list.
    Folder,
    /// A chart in the list.
    Chart,
    /// The chart under the cursor.
    Cursor,
    /// Why a chart was refused, or the library's trouble.
    Notice,
    /// The keys.
    Help,
}

impl LineStyle {
    const fn color(self) -> [u8; 4] {
        match self {
            Self::Title => [255, 255, 255, 255],
            Self::Search => [140, 220, 255, 255],
            Self::Folder => [255, 210, 120, 255],
            Self::Chart => [210, 210, 210, 255],
            Self::Cursor => [255, 255, 255, 255],
            Self::Notice => [255, 120, 110, 255],
            Self::Help => [150, 150, 150, 255],
        }
    }
}

/// One line of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuLine {
    /// What it says.
    pub text: String,
    /// How it looks.
    pub style: LineStyle,
}

/// What the select screen shows: at most [`PAGE_LINES`] lines, top down.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuPage {
    /// The lines.
    pub lines: Vec<MenuLine>,
    /// Where text is typed, when a text box has focus.
    pub caret: Option<Caret>,
}

/// Where text is typed on a page: the IME's composition in line `line`,
/// from byte `start` of its text to byte `end` (equal when nothing is
/// composed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caret {
    /// The line, from the top.
    pub line: usize,
    /// Where the composition starts: the caret, before it.
    pub start: usize,
    /// Where the composition ends.
    pub end: usize,
}

/// Where the window learns what was drawn: the caret, which the IME's
/// windows open beside, and the first frame presented.
pub trait WindowSink: Send {
    /// The caret's area `[left, top, width, height]` in layout pixels
    /// (1920×1080), or `None` when no text box has focus.
    fn caret(&self, area: Option<[f32; 4]>);
    /// The flag a frame that reached the window sets: the window, which
    /// looks at it until it is shown, can show then. Setting it allocates
    /// nothing, so a play's frame may set it.
    fn presented(&self) -> Arc<AtomicBool>;
}

/// The launch screen's fade in from black, and its fade out.
const SPLASH_FADE: Duration = Duration::from_millis(300);
/// The shortest time the launch screen shows, fades included: its fade
/// out begins no earlier than [`SPLASH_FADE`] before it.
pub const SPLASH: Duration = Duration::from_millis(1_500);

/// The launch screen's course (design.md "Rendering and Skins", the
/// launch screen): it fades in, holds until what follows it has arrived,
/// then fades out, and what follows draws from the fade's end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    /// When its fade out begins, after it began; none until what follows
    /// arrived.
    fade: Option<Duration>,
}

impl Launch {
    /// The launch screen of a screen that does not hold it
    /// ([`crate::render_side::Screen::launch_holds`]): its fade out
    /// begins at [`SPLASH`] less [`SPLASH_FADE`] whatever follows, and it
    /// is over at [`SPLASH`], however late what follows comes.
    pub fn fixed() -> Self {
        Self {
            fade: Some(SPLASH.saturating_sub(SPLASH_FADE)),
        }
    }

    /// What follows arrived `elapsed` after the launch screen began: its
    /// fade out begins then, or at [`SPLASH`] less [`SPLASH_FADE`] if that
    /// is later. A later arrival changes nothing.
    pub fn followed(&mut self, elapsed: Duration) {
        if self.fade.is_none() {
            self.fade = Some(elapsed.max(SPLASH.saturating_sub(SPLASH_FADE)));
        }
    }

    /// Whether the launch screen is over `elapsed` after it began: its
    /// fade out has ended. An end past the clock's range is over at the
    /// range's end.
    pub fn over(self, elapsed: Duration) -> bool {
        self.fade
            .is_some_and(|fade| elapsed >= fade.saturating_add(SPLASH_FADE))
    }

    /// Its opacity `elapsed` after it began: up from 0 over
    /// [`SPLASH_FADE`], 255 while it holds, down to 0 over [`SPLASH_FADE`]
    /// from its fade out's start, and 0 after.
    pub fn alpha(self, elapsed: Duration) -> u8 {
        let fade = SPLASH_FADE.as_micros();
        let at = elapsed.as_micros();
        let left = self.fade.map_or(fade, |start| {
            start
                .saturating_add(SPLASH_FADE)
                .as_micros()
                .saturating_sub(at)
        });
        let ramp = at.min(left).min(fade);
        // At most 255 × fade / fade.
        u8::try_from(ramp * 255 / fade).unwrap_or(u8::MAX)
    }
}

/// `text` laid out in `fonts` centred on the 1920-pixel layout at `top`.
fn centered(fonts: &mut Fonts, text: &str, top: f32, size: f32, color: [u8; 4]) -> TextBlock {
    let style = |left| TextStyle {
        left,
        top,
        size,
        color,
    };
    let width = TextBlock::new(fonts, text, style(0.0)).width();
    TextBlock::new(fonts, text, style((1920.0 - width) / 2.0))
}

/// The launch screen's step line: its top and size in layout pixels, and
/// its colour, the version's.
const STEP_TOP: f32 = 760.0;
const STEP_SIZE: f32 = 30.0;
const STEP_COLOR: [u8; 4] = [150, 150, 150, 0];

/// The launch screen's text, the name and version laid out once and the
/// step line each time it changes, and the opacity last prepared.
struct Splash {
    name: TextBlock,
    version: TextBlock,
    /// The step line as last laid out, and its block (none while empty).
    step_text: String,
    step: Option<TextBlock>,
    alpha: Option<u8>,
}

impl Splash {
    /// The game's name and version, centered, with no step line.
    fn new(fonts: &mut Fonts) -> Self {
        let version = format!("version {}", env!("CARGO_PKG_VERSION"));
        Self {
            name: centered(fonts, "tapestry", 420.0, 120.0, [255, 255, 255, 0]),
            version: centered(fonts, &version, 590.0, 30.0, STEP_COLOR),
            step_text: String::new(),
            step: None,
            alpha: None,
        }
    }
}

/// The caret's area on `page`, `[left, top, width, height]` in layout
/// pixels: from where the composition starts to where it ends (at least a
/// pixel wide), over the line's height. `width` measures a prefix of the
/// caret's line as it is laid out. `None` without a caret, or with one
/// outside the page or its line's text.
pub fn caret_area(page: &MenuPage, mut width: impl FnMut(&str) -> f32) -> Option<[f32; 4]> {
    let caret = page.caret?;
    if caret.line >= PAGE_LINES {
        return None;
    }
    let text = &page.lines.get(caret.line)?.text;
    let start = width(text.get(..caret.start)?);
    let end = width(text.get(..caret.end.max(caret.start))?);
    Some([
        LEFT + start,
        line_top(caret.line),
        (end - start).max(1.0),
        LINE_STEP,
    ])
}

/// The top of line `i` of the select screen, in layout pixels.
pub(crate) fn line_top(i: usize) -> f32 {
    lines_from(TOP, i)
}

/// The top of line `i` of lines starting at `top`.
fn lines_from(top: f32, i: usize) -> f32 {
    // At most `PAGE_LINES` lines: exact in f32.
    top + LINE_STEP * i as f32
}

/// `page`'s lines laid out in `fonts` from `left` and `top`, and its
/// caret's area.
fn lay_out(
    fonts: &mut Fonts,
    page: &MenuPage,
    left: f32,
    top: f32,
) -> (Vec<TextBlock>, Option<[f32; 4]>) {
    let blocks: Vec<TextBlock> = page
        .lines
        .iter()
        .take(PAGE_LINES)
        .enumerate()
        .map(|(i, line)| {
            let style = TextStyle {
                left,
                top: lines_from(top, i),
                size: TEXT_SIZE,
                color: line.style.color(),
            };
            TextBlock::new(fonts, &line.text, style)
        })
        .collect();
    let area = caret_area(page, |prefix| {
        let style = TextStyle {
            left: LEFT,
            top: 0.0,
            size: TEXT_SIZE,
            color: [0; 4],
        };
        TextBlock::new(fonts, prefix, style).width()
    });
    (blocks, area)
}

/// The underline of `page`'s composition, from its caret's `area`: none
/// when nothing is composed.
fn underline(page: &MenuPage, area: Option<[f32; 4]>) -> Option<[f32; 4]> {
    area.filter(|_| page.caret.is_some_and(|c| c.end > c.start))
        .map(|[x, y, w, h]| [x, y + h - 6.0, w, 2.0])
}

/// What the selection skin's text on this screen was prepared for: text
/// prepared for another device, size, update or skin state is prepared
/// again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SelectionKey {
    device: u64,
    target: [u32; 2],
    lifetime: u64,
    revision: u64,
    state: u64,
}

impl SelectionKey {
    /// The key at any revision of its lifetime: an update of the entry
    /// that names the prepared entry has the rows and labels its state was
    /// prepared with, whichever revision it is.
    const fn entry(self) -> Self {
        Self {
            revision: 0,
            ..self
        }
    }
}

/// The strip's sprites over a selection skin, in layout pixels: a dark
/// band under each line shown (the search line, the notice and the
/// list-cut line), one under the `panel` lines that end the `lines`, and
/// the composition's underline; none without a line. At most
/// [`render::STRIP_SPRITES`]; allocates nothing.
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn strip_sprites(
    lines: usize,
    panel: usize,
    underline: Option<[f32; 4]>,
    out: &mut [Sprite; render::STRIP_SPRITES],
) -> usize {
    let band = |i: usize, height: usize| Sprite {
        rect: [
            0.0,
            line_top(i) - 3.0,
            1_920.0,
            line_top(i + height) - line_top(i),
        ],
        uv: solid_uv(),
        color: [0.0, 0.0, 0.0, 0.75],
        ..Sprite::default()
    };
    let native = lines.saturating_sub(panel);
    let mut n = 0;
    let bands = native.min(render::STRIP_SPRITES - 2);
    for (i, slot) in out.iter_mut().take(bands).enumerate() {
        *slot = band(i, 1);
        n += 1;
    }
    if panel > 0
        && let Some(slot) = out.get_mut(n)
    {
        *slot = band(native, panel);
        n += 1;
    }
    if let (Some(rect), Some(slot)) = (underline, out.get_mut(n)) {
        *slot = Sprite {
            rect,
            uv: solid_uv(),
            color: [1.0; 4],
            ..Sprite::default()
        };
        n += 1;
    }
    n
}

/// The result strip's bands for `lines` lines, in layout pixels: one dark
/// band under each, from the top, at most
/// [`render::RESULT_STRIP_SPRITES`]. Allocates nothing.
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn result_strip_sprites(lines: usize, out: &mut [Sprite; render::RESULT_STRIP_SPRITES]) -> usize {
    let mut n = 0;
    for (i, slot) in out.iter_mut().take(lines).enumerate() {
        *slot = Sprite {
            rect: [0.0, line_top(i) - 3.0, 1_920.0, LINE_STEP],
            uv: solid_uv(),
            color: [0.0, 0.0, 0.0, 0.75],
            ..Sprite::default()
        };
        n += 1;
    }
    n
}

/// Where the load's lines start on the play screen while a chart loads:
/// right of the lanes, under the measurement overlay's place.
const LOADING_LEFT: f32 = 1_000.0;
const LOADING_TOP: f32 = 400.0;

/// The renderer, with the select screen's text when it draws menus.
pub struct MenuScreen {
    renderer: Renderer,
    /// The attempt's chart-image publication in hand and its images,
    /// stepped by the uploader's boundaries.
    chart: Option<(render::ChartUpload, Arc<crate::chart_images::ChartImages>)>,
    /// A result view's chart-image publication in hand and its images
    /// ([`Screen::begin_result_view`]), stepped after the attempt's.
    result_chart: Option<(render::ChartUpload, Arc<crate::chart_images::ChartImages>)>,
    /// That publication's end, or its table ready at once, until the
    /// view's staging is answered.
    result_table: Option<Result<skin_model::chart_image::ChartTable, RenderError>>,
    /// The font, read once per screen: when it is built on a screen that
    /// draws menus, and on a screen for plays only when its first page
    /// comes, or ahead of a page known to come ([`Screen::read_font_ahead`]).
    fonts: Option<Fonts>,
    /// The font being read on a thread of its own, ahead of the page that
    /// needs it.
    font_ahead: Option<FontJob>,
    /// That read failed, or its thread could not be started: the pending
    /// presentation keeps its bitmap line and the result strip is left
    /// out for this screen's life, with no read on the render thread.
    font_failed: bool,
    /// The text prepared for this renderer, and the page it shows.
    text: Option<MenuText>,
    /// The cursor's line of the prepared page.
    cursor: Option<usize>,
    /// The prepared page's composition, underlined: `[left, top, width,
    /// height]` in layout pixels.
    underline: Option<[f32; 4]>,
    /// Where the caret's area goes.
    sink: Option<Box<dyn WindowSink>>,
    /// What a presented frame sets, from the sink.
    presented: Option<Arc<AtomicBool>>,
    /// The caret's area last sent there; `None` before the first.
    sent: Option<Option<[f32; 4]>>,
    /// The launch screen, once drawn.
    splash: Option<Splash>,
    /// Built for the song selection launch, whose launch screen holds
    /// until what follows it arrives ([`Screen::launch_holds`]).
    launch: bool,
    /// The target changed size since the text was last prepared: the
    /// page shown is prepared again before its next frame.
    stale: bool,
    /// The chosen chart's text as the loading presentation holds it.
    chosen: ChosenTextState,
    /// The strip's search line and notice over a selection skin.
    strip: Option<MenuText>,
    /// The strip's lines prepared.
    strip_lines: usize,
    /// The open panel's lines that end them.
    strip_panel: usize,
    /// The strip's lines last prepared, and whether the last selection
    /// frame drew the strip (tests).
    #[cfg(all(test, feature = "dev-tools"))]
    strip_shown: (Vec<String>, bool),
    /// The strip's sprites the last selection frame staged (tests).
    #[cfg(all(test, feature = "dev-tools"))]
    strip_staged: usize,
    /// The strip's composition, underlined.
    strip_underline: Option<[f32; 4]>,
    /// What the selection skin's text and the strip were prepared for.
    selection_key: Option<SelectionKey>,
    /// The entry whose rows and text were prepared ahead of it and
    /// attached to its state (design.md "Load Pipeline", Selection's own
    /// frame), at any revision ([`SelectionKey::entry`]), and the prepared
    /// entry it took: its first frame prepares the strip alone when its
    /// update still names that entry.
    adopted: Option<(SelectionKey, u64)>,
    /// The fallback page was not laid out for the selection prepared: a
    /// refusal lays it out before drawing it.
    page_owed: bool,
    /// The caret's area of the fallback page prepared with the selection
    /// skin, sent when a refusal draws the page.
    page_caret: Option<[f32; 4]>,
    /// The result strip's text: the one drawn, then the ones prepared for
    /// the commit point to take (the S10-09i design's D1), each with its
    /// lines' count.
    result_strip: [(Option<MenuText>, usize); 3],
    /// Each slot's strip lines asked for while the font was being read,
    /// laid out once it is ([`Screen::settle_result_strips`]); they move
    /// with their slot at the commit point.
    owed_strip: [Option<Vec<String>>; 3],
    /// Each slot's strip lines as laid out, for the target they were
    /// placed on: a target change owes them again ([`Screen::resize`]);
    /// they move with their slot at the commit point.
    laid_strip: [Vec<String>; 3],
    /// The last result frame built was in its skin's outro (its fade-out
    /// begun): it draws no strip (design.md "Rendering and Skins", a
    /// result skin).
    result_outro: bool,
    /// A frame's app work allocates once while set (tests: the allocation
    /// guards' positive control).
    #[cfg(all(test, feature = "dev-tools"))]
    alloc_probe: bool,
    /// The views the selection skin has taken (tests).
    #[cfg(all(test, feature = "dev-tools"))]
    selection_views: u64,
    /// The pages laid out, and the strip's texts made by a selection
    /// frame's preparation (tests).
    #[cfg(all(test, feature = "dev-tools"))]
    pages_laid: u64,
    #[cfg(all(test, feature = "dev-tools"))]
    strip_texts_made: u64,
    /// The run's media session, which plays the skins' movies; without
    /// one no movie is opened.
    media: Option<Arc<MediaHub>>,
    /// The movies of the screen instance shown or being prepared, with
    /// their holder and the renderer's part of them, and the newest video
    /// manifest the BGA job sent, with its BGA generation, which a play
    /// preparation's set of that generation takes.
    movies: ScreenMovies,
    /// The play preparation whose movies' readiness is awaited, staged.
    movie_wait: Option<u64>,
    /// The BGA generation current when a play preparation was last polled.
    bga_now: u64,
    /// A swap chain's grants in place of the target's (tests: an
    /// offscreen target paced as a window's).
    #[cfg(all(test, feature = "dev-tools"))]
    grants: Option<Arc<TestGrants>>,
}

/// A swap chain's grants for a test: each frame wait takes one of
/// `permits`, `waits` counting the waits begun (tests).
#[cfg(all(test, feature = "dev-tools"))]
#[derive(Debug, Default)]
pub(crate) struct TestGrants {
    pub(crate) permits: std::sync::atomic::AtomicU32,
    pub(crate) waits: std::sync::atomic::AtomicU64,
}

#[cfg(all(test, feature = "dev-tools"))]
impl TestGrants {
    /// Takes a permit, waiting at most `within` for one.
    fn take(&self, within: std::time::Duration) -> bool {
        self.waits.fetch_add(1, Ordering::SeqCst);
        let end = std::time::Instant::now() + within;
        loop {
            if self
                .permits
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return true;
            }
            if std::time::Instant::now() >= end {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_micros(500));
        }
    }
}

/// One request for the chosen chart's text: the installation, size and
/// lifetime it is for (the installation by its key `K`), and the revision
/// of the fields it is prepared from.
#[derive(Clone, Debug)]
struct AskedText<K = LoadingTextKey> {
    key: K,
    target: [u32; 2],
    lifetime: u64,
    revision: u64,
    chart: Arc<ChosenChart>,
}

impl<K: PartialEq> AskedText<K> {
    /// Whether both are for the same installation, size and lifetime.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn same_place(&self, other: &Self) -> bool {
        self.key == other.key && self.target == other.target && self.lifetime == other.lifetime
    }

    /// Whether both are the same request.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn same_request(&self, other: &Self) -> bool {
        self.same_place(other) && self.revision == other.revision
    }
}

/// Where the chosen chart's text stands on this screen (design.md
/// "Rendering and Skins"): the request asked last, the request whose text
/// every slot holds, the one in the uploader's hand, and the last one
/// refused, which is not asked again.
#[derive(Debug, Default)]
struct ChosenTextState {
    /// The request asked last: its installation, the target applied, its
    /// lifetime and newest revision.
    current: Option<AskedText>,
    /// What every slot holds; `None` when unknown: after a clear, or a
    /// refusal.
    installed: Option<AskedText>,
    /// The preparation in the uploader's hand, its steps waiting or in
    /// flight; always the current request's.
    in_hand: Option<AskedText>,
    refused: Option<AskedText>,
    /// The device failed under the text in hand: the next loading frame
    /// fails, and the screen is built again.
    failed: bool,
}

impl ChosenTextState {
    /// Whether the current request's text is settled: installed in every
    /// slot, or refused. No request (no installation keeping loading text)
    /// is settled too.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn settled(&self) -> bool {
        text_settled(
            self.current.as_ref(),
            self.installed.as_ref(),
            self.refused.as_ref(),
        )
    }
}

/// Whether request `current` is settled, the slots holding `installed`'s
/// text after `refused` was refused: installed in every slot, or refused
/// as that very request (one refused for another installation, size,
/// lifetime or revision is not this one's). No request is settled too.
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn text_settled<K: PartialEq>(
    current: Option<&AskedText<K>>,
    installed: Option<&AskedText<K>>,
    refused: Option<&AskedText<K>>,
) -> bool {
    current.is_none_or(|c| {
        installed.is_some_and(|i| i.same_request(c)) || refused.is_some_and(|r| r.same_request(c))
    })
}

/// What the chosen chart's text needs before a loading frame.
#[derive(Debug, PartialEq, Eq)]
enum TextPlan {
    /// Nothing: its text is installed, or it was refused.
    Keep,
    /// Clear the slots named, then prepare them.
    Prepare(TextSlots),
}

/// What request `asked` needs, the presentation holding `installed`'s
/// text, after `refused` was refused. A request installed or refused
/// needs nothing. In the place `installed` was prepared for, only the
/// fields that changed are cleared and prepared again; anywhere else, or
/// with what the slots hold unknown, every slot is cleared and prepared,
/// so no field kept from another installation, size or revision draws.
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn text_plan<K: PartialEq>(
    installed: Option<&AskedText<K>>,
    refused: Option<&AskedText<K>>,
    asked: &AskedText<K>,
) -> TextPlan {
    if installed.is_some_and(|i| i.same_request(asked))
        || refused.is_some_and(|r| r.same_request(asked))
    {
        return TextPlan::Keep;
    }
    match installed {
        Some(i) if i.same_place(asked) => TextPlan::Prepare(fields_changed(&i.chart, &asked.chart)),
        _ => TextPlan::Prepare(TextSlots::ALL),
    }
}

/// The slots of the fields that differ between `old` and `new`, with the
/// composites they are part of: what a field change clears until its
/// replacement is installed.
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn fields_changed(old: &ChosenChart, new: &ChosenChart) -> TextSlots {
    [
        (TextField::Title, &old.title, &new.title),
        (TextField::Subtitle, &old.subtitle, &new.subtitle),
        (TextField::Artist, &old.artist, &new.artist),
        (TextField::Subartist, &old.subartist, &new.subartist),
        (TextField::Genre, &old.genre, &new.genre),
    ]
    .into_iter()
    .filter(|(_, a, b)| a != b)
    .fold(TextSlots::NONE, |slots, (f, _, _)| {
        slots.with(TextSlots::field(f))
    })
}

/// The runtime fonts read when a page needed one (`[0]`), and those read
/// ahead on their own thread (`[1]`), each counted once its read is sent
/// to the screen (tests).
#[cfg(test)]
pub(crate) static FONT_READS: [std::sync::atomic::AtomicU64; 2] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

/// While set, a font read on its own thread waits before reading
/// (tests: the worker held).
#[cfg(test)]
pub(crate) static HOLD_FONT_READ: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// While set, a font read on its own thread fails (tests).
#[cfg(test)]
pub(crate) static FAIL_FONT_READ: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// While set, the font's thread cannot be started (tests).
#[cfg(test)]
pub(crate) static FAIL_FONT_SPAWN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Waits while [`HOLD_FONT_READ`] is set, at most 20 s (tests).
#[cfg(test)]
fn hold_font_read() {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while HOLD_FONT_READ.load(Ordering::SeqCst) && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// The font read on a thread of its own: its read, sent once it ends;
/// the thread gone with nothing sent is a read that panicked.
type FontJob = std::sync::mpsc::Receiver<Result<Fonts, render::text::TextError>>;

/// A screen's page font, read or being read, carried to the screen that
/// replaces it ([`Screen::take_page_font`]).
pub(crate) enum PageFont {
    /// Read.
    Read(Box<Fonts>),
    /// Being read on its own thread.
    Reading(FontJob),
}

/// The runtime font for a page that needs it now: the one read ahead
/// (`ahead`) once its thread ends, else read here, in the frame.
fn read_font(ahead: &mut Option<FontJob>) -> Result<Fonts, render::text::TextError> {
    if let Some(job) = ahead.take()
        && let Ok(fonts) = job.recv()
    {
        return fonts;
    }
    #[cfg(test)]
    FONT_READS[0].fetch_add(1, Ordering::SeqCst);
    Fonts::runtime()
}

/// Whether the page font is in hand, never waiting for its thread and
/// never reading it here: a read the thread sent is taken at once; a read
/// that failed or panicked, or a thread that could not be started,
/// sets `failed`, and nothing reads it again for this screen.
fn font_now(fonts: &mut Option<Fonts>, ahead: &mut Option<FontJob>, failed: &mut bool) -> bool {
    if fonts.is_some() {
        return true;
    }
    if *failed {
        return false;
    }
    match ahead.take() {
        Some(job) => match job.try_recv() {
            Ok(Ok(read)) => {
                *fonts = Some(read);
                true
            }
            Ok(Err(e)) => {
                crate::render_report::report(format_args!(
                    "render: the menu font could not be read: {e}"
                ));
                *failed = true;
                false
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                crate::render_report::report(format_args!("render: the menu font's read panicked"));
                *failed = true;
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                *ahead = Some(job);
                false
            }
        },
        None => {
            crate::render_report::report(format_args!(
                "render: the menu font's thread could not be started"
            ));
            *failed = true;
            false
        }
    }
}

impl MenuScreen {
    /// Paced by `grants` as a swap chain's frames, whatever the target
    /// (tests).
    #[cfg(all(test, feature = "dev-tools"))]
    #[must_use]
    pub(crate) fn with_test_grants(mut self, grants: Arc<TestGrants>) -> Self {
        self.grants = Some(grants);
        self
    }

    /// [`font_now`], its read begun on its own thread first when none is.
    fn font_now(&mut self) -> bool {
        <Self as Screen>::read_font_ahead(self);
        font_now(&mut self.fonts, &mut self.font_ahead, &mut self.font_failed)
    }

    /// `renderer`, drawing menus in the page font a screen built again
    /// takes from `saved`, where the screen it replaces left it, with no
    /// font read; else in the one `read` reads now (design.md "Rendering
    /// and Skins", the result's hold).
    ///
    /// # Errors
    ///
    /// `read`'s, when `saved` holds no font.
    pub(crate) fn with_page_font(
        renderer: Renderer,
        saved: &mut Option<PageFont>,
        read: impl FnOnce() -> Result<Fonts, render::text::TextError>,
    ) -> Result<Self, render::text::TextError> {
        let mut screen = match saved.take() {
            Some(PageFont::Read(fonts)) => Self::new(renderer, Some(*fonts)),
            Some(PageFont::Reading(job)) => {
                let mut screen = Self::new(renderer, None);
                screen.font_ahead = Some(job);
                screen
            }
            None => Self::new(renderer, Some(read()?)),
        };
        // The song selection launch's screen.
        screen.launch = true;
        Ok(screen)
    }

    /// `renderer`, drawing menus in `fonts`; a screen for plays only has
    /// none, draws a black launch screen, and reads the font when it first
    /// has a page to draw.
    pub const fn new(renderer: Renderer, fonts: Option<Fonts>) -> Self {
        Self {
            renderer,
            chart: None,
            result_chart: None,
            result_table: None,
            fonts,
            font_ahead: None,
            font_failed: false,
            text: None,
            cursor: None,
            underline: None,
            sink: None,
            presented: None,
            sent: None,
            splash: None,
            launch: false,
            stale: false,
            chosen: ChosenTextState {
                current: None,
                installed: None,
                in_hand: None,
                refused: None,
                failed: false,
            },
            strip: None,
            strip_lines: 0,
            strip_panel: 0,
            #[cfg(all(test, feature = "dev-tools"))]
            strip_shown: (Vec::new(), false),
            #[cfg(all(test, feature = "dev-tools"))]
            strip_staged: 0,
            strip_underline: None,
            selection_key: None,
            adopted: None,
            page_owed: false,
            page_caret: None,
            result_strip: [(None, 0), (None, 0), (None, 0)],
            owed_strip: [None, None, None],
            laid_strip: [Vec::new(), Vec::new(), Vec::new()],
            result_outro: false,
            #[cfg(all(test, feature = "dev-tools"))]
            alloc_probe: false,
            #[cfg(all(test, feature = "dev-tools"))]
            selection_views: 0,
            #[cfg(all(test, feature = "dev-tools"))]
            pages_laid: 0,
            #[cfg(all(test, feature = "dev-tools"))]
            strip_texts_made: 0,
            media: None,
            movies: ScreenMovies::new(),
            movie_wait: None,
            bga_now: 0,
            #[cfg(all(test, feature = "dev-tools"))]
            grants: None,
        }
    }

    /// Plays the skins' movies through the run's media session `hub`.
    #[must_use]
    pub fn with_media(mut self, hub: Arc<MediaHub>) -> Self {
        self.media = Some(hub);
        self
    }

    /// Opens the movie set of the play an attempt is prepared with for
    /// preparation `request`, published in loading lifetime `lifetime`,
    /// its own whatever was held before (a practice round and a retry
    /// included): the chart's videos from the manifest of the current BGA
    /// generation, once it is there, and then the movies of `skin` staged,
    /// else of the play skin in use; a start before `boundary` landed
    /// there or not counted.
    /// The attempt draws no chart video until its set takes the manifest
    /// ([`offer_manifest`](Self::offer_manifest)).
    fn open_play_movies(
        &mut self,
        skin: Option<&Arc<SkinBundle>>,
        request: u64,
        lifetime: Option<u64>,
        boundary: crate::movie_frame::Boundary,
    ) {
        let hub = self.media.clone();
        let bundle = skin
            .cloned()
            .or_else(|| self.renderer.installed(ScreenKind::Play).cloned());
        let bga = self.bga_now;
        self.renderer
            .set_chart_videos(skin_model::bga::ChartVideos::default());
        let start = std::time::Instant::now();
        self.movies
            .open(Holder::Preparing(request), &mut self.renderer, || {
                let mut set = MovieSet::play(hub.as_ref()?, bundle, bga, boundary, start);
                set.loading = lifetime;
                Some(set)
            });
        self.offer_manifest(start);
    }

    /// Whether the movies of play preparation `request` are settled at
    /// `now`: its set's manifest taken (or its deadline passed without
    /// one) and each movie's first frame staged, absent or lost; their
    /// shows published for the loading frames. True with no set of it.
    fn play_movies_settled(&mut self, request: u64, now: std::time::Instant) -> bool {
        let Some((Holder::Preparing(r), m)) = self.movies.get_mut() else {
            return true;
        };
        if r != request {
            return true;
        }
        let chart = m.settle_chart(now);
        let (settled, shows) = m.movies.prepare(&mut self.renderer, now);
        // The loading frames draw them too, whichever installation draws
        // those.
        self.renderer.set_loading_movies(shows);
        chart && settled
    }

    /// The attempt's video manifest of BGA generation `generation` comes
    /// at `now`: kept, and offered to the play preparation's set.
    fn chart_manifest_at(
        &mut self,
        generation: u64,
        manifest: crate::bga::Manifest,
        now: std::time::Instant,
    ) {
        self.movies.keep_manifest(generation, manifest);
        self.offer_manifest(now);
    }

    /// The play preparation's set waiting for the manifest held takes it
    /// at `now`, within its wait ([`ScreenMovies::offer`]), and the
    /// attempt's play, in the skin in use and the one staged, draws its
    /// chart videos from the slots it names (design.md "Rendering and
    /// Skins", BGA).
    fn offer_manifest(&mut self, now: std::time::Instant) {
        if let Some(videos) = self.movies.offer(now) {
            self.renderer.set_chart_videos((*videos).clone());
        }
    }

    /// A frame of selection's entry `lifetime` with the skin `bundle`: a set
    /// of another screen is retired, and the entry's own movies are opened
    /// unless they are held already.
    fn enter_selection_movies(&mut self, bundle: &Arc<SkinBundle>, lifetime: u64) {
        self.movies
            .drawn(Drawn::Selection(lifetime), &mut self.renderer);
        if self.movies.get().is_some() {
            return;
        }
        let hub = self.media.clone();
        self.movies
            .open(Holder::Selection(lifetime), &mut self.renderer, || {
                MovieSet::open(
                    hub.as_ref()?,
                    ScreenKind::Selection,
                    bundle,
                    std::time::Instant::now(),
                )
            });
    }

    /// The loading frame `frame`'s movie poll: the movies of the play
    /// being prepared or committed in `frame`'s loading lifetime, polled at
    /// the frame's time on the frame clock READY and the play go on with,
    /// and their shows published for the frame; a set of another screen is
    /// retired first. A set whose preparation was published in another
    /// lifetime (a Start quit after its commit, before READY) shows nothing
    /// in this one: no frame, no loss, no clock started by it.
    fn loading_movies(&mut self, frame: &LoadingFrame<'_>) {
        self.movies.drawn(Drawn::Other, &mut self.renderer);
        let Some((Holder::Preparing(_) | Holder::Committed(_), m)) = self.movies.get_mut() else {
            return;
        };
        if m.loading != Some(frame.lifetime) {
            m.movies.unhook();
            self.renderer
                .set_loading_movies(skin_model::movie::MovieShows::default());
            return;
        }
        let (_, shows) = m
            .movies
            .poll(&mut self.renderer, frame.now.0, std::time::Instant::now());
        self.renderer.set_loading_movies(shows);
    }

    /// The frame the last movie hook built was drawn with `timing`: the
    /// set held starts the clock of each movie the frame drew, presented
    /// ([`crate::movie_frame::Movies::presented`]).
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn movies_presented(&mut self, timing: &FrameTiming) {
        if let Some((_, m)) = self.movies.get_mut() {
            m.movies.presented(timing.presented(), timing.movies);
        }
    }

    /// The frame the last movie hook built was not drawn: it starts no
    /// clock ([`crate::movie_frame::Movies::unhook`]).
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn movies_unhooked(&mut self) {
        if let Some((_, m)) = self.movies.get_mut() {
            m.movies.unhook();
        }
    }

    /// The play frame's movie hook at `at` on the frame clock
    /// ([`crate::movie_frame`]): what the play screen's movies show.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn play_movies(
        &mut self,
        at: i64,
        chart: crate::movie_frame::ChartAt,
    ) -> skin_model::movie::MovieShows {
        match self.movies.get_mut() {
            Some((Holder::Playing, m)) => {
                m.movies
                    .play_frame(&mut self.renderer, at, chart, std::time::Instant::now())
            }
            _ => skin_model::movie::MovieShows::default(),
        }
    }

    /// The selection frame's movie hook at `now` ([`crate::movie_frame`]):
    /// what the selection skin's movies show.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn selection_movies(&mut self, now: bms_model::TimeUs) -> skin_model::movie::MovieShows {
        match self.movies.get_mut() {
            Some((Holder::Selection(_), m)) => {
                m.movies
                    .frame(&mut self.renderer, now.0, std::time::Instant::now())
            }
            _ => skin_model::movie::MovieShows::default(),
        }
    }

    /// Brings the selection skin's text, the strip and the fallback page
    /// to `u` when it is not prepared for it on this screen: the page
    /// first (what a refusal draws), then the strip, then the skin's state
    /// and its lines. Allocates: on an update or a resize, outside a
    /// frame's build.
    ///
    /// # Errors
    ///
    /// The outer error is the device's or the font's: the screen is built
    /// again. The inner one is the skin's refusal of its text on a healthy
    /// device.
    fn prepare_selection(
        &mut self,
        u: &SelectionUpdate,
        logic: &mut SelectionLogic,
        changed: bool,
    ) -> Result<Result<(), String>, RenderError> {
        let key = SelectionKey {
            device: self.renderer.device_generation(),
            target: self.renderer.target(),
            lifetime: u.lifetime,
            revision: u.revision,
            state: logic.id,
        };
        if !changed && !self.stale && self.selection_key == Some(key) {
            return Ok(Ok(()));
        }
        self.selection_key = None;
        let notice = logic.script_stop.map(crate::screens::ScriptStop::notice);
        // The entry prepared ahead of it, at whichever revision still names
        // it: its rows and text are attached to its state, so the strip
        // alone is laid out, and the fallback page only if a refusal draws
        // it.
        let adopted = self
            .adopted
            .take()
            .is_some_and(|(k, id)| k == key.entry() && u.prefetched == Some(id));
        let overlay = u.strip.panel_overlay(logic.bundle.skin());
        if adopted && !self.stale {
            self.prepare_strip(&u.strip, notice, overlay)?;
            self.page_owed = true;
            self.selection_key = Some(key);
            return Ok(Ok(()));
        }
        self.page_owed = false;
        self.page_caret = self.prepare_page(&u.page, LEFT, TOP)?;
        self.prepare_strip(&u.strip, notice, overlay)?;
        let skin = Arc::clone(logic.bundle.skin());
        #[cfg(all(test, feature = "dev-tools"))]
        {
            self.selection_views += 1;
        }
        if let Err(e) = skin.update_selection(&mut logic.sel, &u.view, &u.labels) {
            return Ok(Err(e.to_string()));
        }
        match self.renderer.prepare_selection_text(&mut logic.sel) {
            Ok(()) => {}
            Err(e) if e.is_refusal() => return Ok(Err(game::Chain(&e).to_string())),
            Err(e) => return Err(e),
        }
        self.selection_key = Some(key);
        Ok(Ok(()))
    }

    /// The app's share of a selection frame of `u` at `now` with the
    /// application's readouts `app`: the skin's timers from the update's
    /// starts, the skin's frame and the strip's sprites staged, with no
    /// call into wgpu. Allocates nothing.
    ///
    /// # Errors
    ///
    /// The skin's refusal of the frame: nothing is staged.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn build_selection_frame(
        &mut self,
        u: &SelectionUpdate,
        logic: &mut SelectionLogic,
        now: bms_model::TimeUs,
        app: skin_model::AppReadouts,
    ) -> Result<(), BuildError> {
        let timers = u.events.timers();
        // What the skin reads of the frame, frozen for a test device's
        // shots (dev-tools, `--dev-freeze-skin-clock`).
        #[cfg(feature = "dev-tools")]
        let (now, timers, app) = crate::dev::skin_clock::apply(now, timers, app);
        #[cfg(all(test, feature = "dev-tools"))]
        self.probe_alloc();
        let mut sprites = [Sprite::default(); render::STRIP_SPRITES];
        let n = strip_sprites(
            self.strip_lines,
            self.strip_panel,
            self.strip_underline,
            &mut sprites,
        );
        #[cfg(all(test, feature = "dev-tools"))]
        {
            self.strip_staged = n;
        }
        let frame = skin_model::SelectionFrame {
            now,
            target: self.renderer.target(),
            layout: &skin_model::Layout::AUTHOR,
            timers,
            app,
            pointer: logic.pointer,
        };
        // The frame's preparation ends here (dev-tools: the S7-07d
        // gate's whole frames).
        #[cfg(feature = "dev-tools")]
        crate::dev::mark_build();
        self.renderer
            .build_selection(&mut logic.sel, &frame, sprites.get(..n).unwrap_or_default())
    }

    /// Brings the loading presentation's chosen-chart text to `update` on
    /// the installation `on` names (design.md "Rendering and Skins"): the
    /// presentation enters the update's lifetime, and the request it asks
    /// (the installation's key, the target applied, the lifetime and the
    /// newest revision) becomes the current one. Settled (its text
    /// installed, or refused) or in progress (its preparation in the
    /// uploader's hand), nothing more is done, and a preparation in hand
    /// for another request is dropped. Otherwise the slots [`text_plan`]
    /// names are cleared, what every slot holds becomes unknown, and their
    /// text is prepared through the installation's producer into the
    /// uploader's hand, replacing one there; the boundary that sees its
    /// last step complete installs it ([`text_done`](Self::text_done)). A
    /// request refused is not asked again until text installs after it.
    /// Preparing allocates: it runs only when the update needs new text,
    /// never in a frame's build.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn chosen_text(
        &mut self,
        (lifetime, revision): (u64, u64),
        chart: &Arc<ChosenChart>,
        on: LoadingOn,
    ) {
        self.renderer.enter_loading_on(on, lifetime);
        let Some(key) = self.renderer.loading_text_key_on(on) else {
            self.renderer.cancel_loading_text();
            self.chosen = ChosenTextState::default();
            return;
        };
        let asked = AskedText {
            key,
            target: self.renderer.target(),
            lifetime,
            revision,
            chart: Arc::clone(chart),
        };
        self.chosen.current = Some(asked.clone());
        let in_progress = self
            .chosen
            .in_hand
            .as_ref()
            .is_some_and(|h| h.same_request(&asked));
        if self.chosen.settled() || in_progress {
            // A preparation in hand for another request never installs.
            if !in_progress && self.chosen.in_hand.take().is_some() {
                self.renderer.cancel_loading_text();
            }
            return;
        }
        let TextPlan::Prepare(which) = text_plan(
            self.chosen.installed.as_ref(),
            self.chosen.refused.as_ref(),
            &asked,
        ) else {
            return;
        };
        // A clear forgets what the slots hold: the next request that is
        // not this one prepares every slot.
        self.chosen.installed = None;
        self.renderer.clear_loading_text_on(on, which);
        let c = chart;
        fn field(f: &Option<String>) -> &str {
            f.as_deref().unwrap_or_default()
        }
        let chart = ChartText {
            title: field(&c.title),
            subtitle: field(&c.subtitle),
            artist: field(&c.artist),
            subartist: field(&c.subartist),
            genre: field(&c.genre),
        };
        #[cfg(feature = "dev-tools")]
        let p_c = crate::dev::loop_probe::Caller::set(render::probe::LOADING);
        #[cfg(feature = "dev-tools")]
        let p_t = render::probe::Span::start();
        self.renderer
            .prepare_loading_text_on(on, lifetime, revision, which, &chart);
        #[cfg(feature = "dev-tools")]
        {
            crate::dev::loop_probe::mark("ld:text_us", crate::dev::loop_probe::us(p_t.elapsed()));
            drop(p_c);
        }
        self.chosen.in_hand = Some(asked);
    }

    /// The loading text in the uploader's hand ended at a boundary
    /// (`done`): installed, it is what every slot holds; refused (by its
    /// producer, the device or its table), the request is not asked again;
    /// a device failure fails the next loading frame. Text for a request no
    /// longer in hand is ignored, as is text dropped as stale.
    fn text_done(&mut self, done: &render::TextDone) {
        let Some(hand) = self
            .chosen
            .in_hand
            .take_if(|h| h.lifetime == done.lifetime && h.revision == done.revision)
        else {
            return;
        };
        match &done.result {
            Ok(()) => {
                // Every slot holds what was asked: a refusal before it no
                // longer describes them, so it is forgotten.
                self.chosen.installed = Some(hand);
                self.chosen.refused = None;
            }
            Err(render::TextFault::Install(e @ LoadingTextError::Table(_))) => {
                crate::render_report::report(format_args!(
                    "render: the chosen chart's text was not installed: {e}"
                ));
                self.chosen.installed = None;
                self.chosen.refused = Some(hand);
            }
            // Its installation, lifetime or revision has passed: the next
            // pass asks again.
            Err(render::TextFault::Install(_)) => {}
            Err(render::TextFault::Prepare(e)) if e.is_refusal() => {
                crate::render_report::report(format_args!(
                    "render: the chosen chart's text was not prepared: {}",
                    game::Chain(e)
                ));
                self.chosen.installed = None;
                self.chosen.refused = Some(hand);
            }
            // The device failed: the screen is dropped and built again.
            Err(render::TextFault::Prepare(_)) => self.chosen.failed = true,
        }
    }

    /// The skin's loading frame `frame` of the installation `on` names, the
    /// installed one or a staging before its commit, then, over the simple
    /// skin's frame only, the lines ([`Screen::loading`],
    /// [`render::Renderer::loading_lines`]). The chosen chart's text is
    /// brought to the lifetime's state `update` for that installation
    /// ([`chosen_text`](Self::chosen_text)) and the lines are laid out
    /// before the frame is built, outside its work; a declarative skin's
    /// frame lays out none, and a page changed meanwhile is laid out when
    /// lines are drawn next.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn loading_on(
        &mut self,
        on: LoadingOn,
        page: &MenuPage,
        update: Option<&LoadingUpdate>,
        changed: bool,
        frame: &LoadingFrame<'_>,
    ) -> Result<Result<FrameTiming, BuildError>, RenderError> {
        // The device failed under the loading text in hand at an earlier
        // boundary: the screen is dropped and built again.
        if std::mem::take(&mut self.chosen.failed) {
            return Err(RenderError::DeviceLost);
        }
        // The text was brought to the update by the pass
        // ([`Screen::loading_text`]); the frame only enters its lifetime.
        if update.is_some() {
            self.renderer.enter_loading_on(on, frame.lifetime);
        }
        self.loading_movies(frame);
        let text = if self.renderer.loading_lines(on) {
            if changed || self.stale || self.text.is_none() {
                self.prepare(page, LOADING_LEFT, LOADING_TOP)?;
            }
            let Some(text) = &self.text else {
                return Err(RenderError::OtherRenderersText);
            };
            Some(text)
        } else {
            // The skin shows the load itself: no lines are laid out, and
            // the next page drawn with lines is laid out afresh.
            self.stale |= changed;
            None
        };
        let timing = self.renderer.loading_frame_on(on, frame, text);
        match &timing {
            Ok(Ok(t)) => {
                self.movies_presented(t);
                self.shown(t);
            }
            Ok(Err(_)) | Err(_) => self.movies_unhooked(),
        }
        timing
    }

    /// Tells `sink` of its first frame presented and the caret's area of
    /// each page prepared, and draws a splash page until told what to draw.
    #[must_use]
    pub fn with_sink(mut self, sink: Box<dyn WindowSink>) -> Self {
        self.presented = Some(sink.presented());
        self.sink = Some(sink);
        self
    }

    /// Lays `page` out from `left` and `top` and prepares it as this
    /// renderer's text.
    ///
    /// # Errors
    ///
    /// As the renderer's text, and [`Fonts::runtime`] on a screen for plays
    /// only, whose first page is the first that needs a font.
    fn prepare(&mut self, page: &MenuPage, left: f32, top: f32) -> Result<(), RenderError> {
        let area = self.prepare_page(page, left, top)?;
        self.send(area);
        Ok(())
    }

    /// [`prepare`](Self::prepare), its caret's area returned instead of
    /// sent.
    fn prepare_page(
        &mut self,
        page: &MenuPage,
        left: f32,
        top: f32,
    ) -> Result<Option<[f32; 4]>, RenderError> {
        let fonts = match &mut self.fonts {
            Some(fonts) => fonts,
            none => none.insert(read_font(&mut self.font_ahead)?),
        };
        #[cfg(all(test, feature = "dev-tools"))]
        {
            self.pages_laid += 1;
        }
        let (blocks, area) = lay_out(fonts, page, left, top);
        let refs: Vec<&TextBlock> = blocks.iter().collect();
        let text = self
            .text
            .get_or_insert_with(|| MenuText::new(&self.renderer));
        text.prepare(&self.renderer, fonts, &refs)?;
        self.stale = false;
        self.cursor = page
            .lines
            .iter()
            .take(PAGE_LINES)
            .position(|l| l.style == LineStyle::Cursor);
        self.underline = underline(page, area);
        Ok(area)
    }

    /// The runtime of `logic`, the selection state shown, stopped: the
    /// stop is kept in the state, whose strip shows its notice from this
    /// frame for as long as the state lasts (a screen built again lays it
    /// out from the state), and said once on standard error.
    #[cold]
    fn script_stopped(
        &mut self,
        u: &SelectionUpdate,
        logic: &mut SelectionLogic,
        stop: crate::screens::ScriptStop,
    ) -> Result<(), RenderError> {
        crate::render_report::report(format_args!("render: selection skin: {}", stop.notice()));
        logic.script_stop = Some(stop);
        let overlay = u.strip.panel_overlay(logic.bundle.skin());
        self.prepare_strip(&u.strip, Some(stop.notice()), overlay)
    }

    /// Lays out the strip `strip` over a selection skin: its search line,
    /// notice and list-cut line from the top, then the `panel` lines; the
    /// caret's area goes to the window. `script`, the runtime's stop
    /// notice, is the notice line while `strip` has none, above the
    /// list-cut line.
    fn prepare_strip(
        &mut self,
        strip: &StripText,
        script: Option<&str>,
        panel: Option<&[String]>,
    ) -> Result<(), RenderError> {
        let fonts = match &mut self.fonts {
            Some(fonts) => fonts,
            none => none.insert(read_font(&mut self.font_ahead)?),
        };
        let mut page = strip.page();
        if let Some(text) = script
            && strip.notice.is_none()
        {
            let at = page
                .lines
                .len()
                .saturating_sub(usize::from(strip.cut.is_some()));
            page.lines.insert(
                at,
                MenuLine {
                    text: text.to_owned(),
                    style: LineStyle::Notice,
                },
            );
        }
        let panel = panel.unwrap_or_default();
        page.lines.extend(panel.iter().map(|text| MenuLine {
            text: text.clone(),
            style: LineStyle::Chart,
        }));
        #[cfg(all(test, feature = "dev-tools"))]
        {
            self.strip_shown.0 = page.lines.iter().map(|l| l.text.clone()).collect();
        }
        let (blocks, area) = lay_out(fonts, &page, LEFT, TOP);
        let refs: Vec<&TextBlock> = blocks.iter().collect();
        // A strip with no lines draws nothing: no text is made or
        // prepared for it.
        if !page.lines.is_empty() {
            let text = self.strip.get_or_insert_with(|| {
                #[cfg(all(test, feature = "dev-tools"))]
                {
                    self.strip_texts_made += 1;
                }
                MenuText::new(&self.renderer)
            });
            text.prepare(&self.renderer, fonts, &refs)?;
        }
        self.strip_lines = page.lines.len();
        self.strip_panel = panel.len();
        self.strip_underline = underline(&page, area);
        self.send(area);
        Ok(())
    }

    /// Sends the caret's `area` to the sink when it changed.
    fn send(&mut self, area: Option<[f32; 4]>) {
        if self.sent == Some(area) {
            return;
        }
        if let Some(sink) = &self.sink {
            sink.caret(area);
        }
        self.sent = Some(area);
    }

    /// The strip's lines the result frame built last draws: none in the
    /// skin's outro.
    fn result_strip(&self) -> usize {
        if self.result_outro {
            return 0;
        }
        self.result_strip
            .first()
            .map_or(0, |(t, n)| if t.is_some() { *n } else { 0 })
    }

    /// Its renderer, for the tests that draw on it directly.
    #[cfg(test)]
    pub(crate) const fn renderer_mut(&mut self) -> &mut Renderer {
        &mut self.renderer
    }

    /// The strip's sprites the last selection frame staged.
    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) const fn selection_strip_staged(&self) -> usize {
        self.strip_staged
    }

    /// Tells the window a frame `t` was presented, confirmed by the swap
    /// chain ([`FrameTiming::confirmed`]), with nothing allocated (a
    /// play's frame calls it); passes on whether it was presented.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub(crate) fn shown(&self, t: &FrameTiming) -> bool {
        if t.confirmed()
            && let Some(flag) = &self.presented
        {
            // The confirmation's time, taken before the window can see the
            // flag, so it precedes any show the flag causes (dev-tools).
            #[cfg(feature = "dev-tools")]
            let stamp = (!flag.load(Ordering::Acquire)).then(crate::dev::event_stamp);
            let first = !flag.swap(true, Ordering::AcqRel);
            // The first confirmed present's count and time (dev-tools, the
            // startup's order against the window's show, whose event a
            // recorder stamps on the same tick count).
            #[cfg(feature = "dev-tools")]
            if first {
                let (qpc, tick) = stamp.unwrap_or_default();
                println!(
                    "dev: first present confirmed, present count {}, qpc {qpc}, tick {tick}",
                    t.present_count.unwrap_or(0)
                );
            }
            #[cfg(not(feature = "dev-tools"))]
            let _ = first;
        }
        t.presented()
    }
}

impl MenuScreen {
    /// The result view's text taken in the uploader's hand
    /// ([`render::Renderer::begin_result_text`]): stepping, or its
    /// refusal.
    fn begin_result_text(
        &mut self,
        state: &skin_model::ResultScreen,
    ) -> Result<Result<Option<skin_model::chart_image::ChartTable>, String>, RenderError> {
        match self.renderer.begin_result_text(state) {
            Ok(()) => Ok(Ok(None)),
            Err(e) if e.is_refusal() => Ok(Err(game::Chain(&e).to_string())),
            Err(e) => Err(e),
        }
    }
}

impl Screen for MenuScreen {
    fn load(&mut self, chart: &Chart, section: Option<&Section>) -> Result<(), RenderError> {
        self.renderer.load(chart, section)
    }

    /// Stages `skin` with the attempt's fresh state in the uploader's steps
    /// (`None` until its last step completed, asked again with the same
    /// request), or readies the skin in use in place, answering at once;
    /// a refusal on a healthy device
    /// ([`RenderError::is_refusal`]) refuses the attempt and keeps the
    /// installation in use.
    fn prepare_attempt(
        &mut self,
        a: &AttemptInput<'_>,
        skin: Option<&Arc<SkinBundle>>,
        request: u64,
        lifetime: Option<u64>,
    ) -> Option<Result<Preparation, RenderError>> {
        if self.movie_wait != Some(request) {
            self.movie_wait = None;
            #[cfg(feature = "dev-tools")]
            let p_caller = crate::dev::loop_probe::Caller::set(render::probe::ATTEMPT);
            #[cfg(feature = "dev-tools")]
            let p_t = render::probe::Span::start();
            let done = match skin {
                Some(bundle) => match self.renderer.stage_stepped(bundle, a, request) {
                    Ok(Some(_)) => Ok(()),
                    // Its steps go on: asked again with the same request.
                    Ok(None) => return None,
                    Err(e) => Err(e),
                },
                None => self.renderer.prepare_attempt(a),
            };
            #[cfg(feature = "dev-tools")]
            {
                let took = crate::dev::loop_probe::us(p_t.elapsed());
                crate::dev::loop_probe::mark("att:staged", i64::from(skin.is_some()));
                crate::dev::loop_probe::mark("att:stage_us", took);
                drop(p_caller);
            }
            match done {
                Ok(()) => {}
                // The whole chain: the skin's or the device's own reason too.
                Err(e) if e.is_refusal() => {
                    return Some(Ok(refusal(game::Chain(&e).to_string())));
                }
                Err(e) => return Some(Err(e)),
            }
            // A practice round's videos land at its lead-in's start, at the
            // attempt's speed.
            let boundary = crate::movie_frame::Boundary {
                at: a
                    .section()
                    .map_or(i64::MIN, |s| s.start.0.saturating_sub(s.lead_in.0)),
                k: a.chart.timeline.meta().speed.twentieths(),
            };
            self.open_play_movies(skin, request, lifetime, boundary);
            self.movie_wait = Some(request);
        }
        // The movies' readiness (design.md "Threat Model" T02, L5; "Load
        // Pipeline"): the video manifest taken, the chart's videos and then
        // the skin's opened, their first frames taken as the polls come,
        // and the answer waits for each to settle, never past the
        // preparation's deadline.
        if !self.play_movies_settled(request, std::time::Instant::now()) {
            return None;
        }
        self.movie_wait = None;
        Some(Ok(Preparation::Ready))
    }

    fn device(&self) -> u64 {
        self.renderer.device_generation()
    }

    fn commit(&mut self, token: PreparedToken) -> Result<(), CommitError> {
        let done = if self.renderer.staged().is_some() {
            self.renderer.commit(token)
        } else if token.device == self.renderer.device_generation() {
            Ok(())
        } else {
            Err(CommitError::Device)
        };
        // Committed, the movies are its play's.
        if done.is_ok() {
            self.movies.commit(token.request);
        }
        done
    }

    fn discard(&mut self) {
        self.renderer.discard();
        self.movies.cancel(None, &mut self.renderer);
        self.movie_wait = None;
    }

    fn publish_chart_images(
        &mut self,
        target: render::ChartTarget,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        self.renderer.publish_chart_images(target, images)
    }

    fn publish_chart_absent(
        &mut self,
        target: render::ChartTarget,
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        self.renderer.publish_chart_absent(target)
    }

    fn begin_bga(&mut self, pages: u32) -> Result<skin_model::bga::BgaKey, render::BgaFault> {
        self.renderer.begin_bga(pages)
    }

    fn stage_bga_cells(
        &mut self,
        key: skin_model::bga::BgaKey,
        cells: Vec<(skin_model::bga::CellPlace, Vec<u8>)>,
    ) -> Result<(), render::BgaFault> {
        self.renderer.stage_bga_cells(key, cells)
    }

    fn upload_boundary(
        &mut self,
        past: &mut dyn render::UploadGate,
        slice: Duration,
    ) -> render::Uploaded {
        // The attempt's images first; a result view's while it has none.
        let attempt = self.chart.is_some();
        let chart = match (&mut self.chart, &mut self.result_chart) {
            (Some((up, set)), _) | (None, Some((up, set))) => Some((up, set.fitted())),
            (None, None) => None,
        };
        let mut up = self.renderer.upload_boundary_within(slice, past, chart);
        if attempt {
            if up.chart.is_some() {
                self.chart = None;
            }
        } else if let Some(end) = up.chart.take() {
            // The result view's: its own, never the attempt's answer.
            self.result_chart = None;
            self.result_table = Some(end);
        }
        if let Some(done) = &up.text {
            self.text_done(done);
        }
        up
    }

    fn upload_state(&self) -> render::UploadState {
        let charts = self.chart.is_some() || self.result_chart.is_some();
        match (self.renderer.upload_state(), charts) {
            (render::UploadState::Idle, true) if self.renderer.step_in_flight() => {
                render::UploadState::InFlight
            }
            (render::UploadState::Idle, true) => render::UploadState::Ready,
            (state, _) => state,
        }
    }

    fn upload_waited(&self) -> bool {
        self.chart.is_some() || self.result_chart.is_some() || self.renderer.waited_upload()
    }

    fn loading_text(
        &mut self,
        lifetime: u64,
        revision: u64,
        chart: &Arc<ChosenChart>,
        on: Option<PreparedToken>,
    ) {
        let on = on.map_or(LoadingOn::Installed, LoadingOn::Staged);
        self.chosen_text((lifetime, revision), chart, on);
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn text_settled(
        &self,
        lifetime: u64,
        revision: Option<u64>,
        on: Option<PreparedToken>,
    ) -> bool {
        let on = on.map_or(LoadingOn::Installed, LoadingOn::Staged);
        // Nothing to wait for where the installation keeps no text, as
        // `chosen_text` asks nothing there.
        let Some(key) = self.renderer.loading_text_key_on(on) else {
            return true;
        };
        let target = self.renderer.target();
        self.chosen.current.as_ref().is_some_and(|c| {
            c.key == key
                && c.target == target
                && c.lifetime == lifetime
                && Some(c.revision) == revision
        }) && self.chosen.settled()
    }

    fn begin_chart_images(
        &mut self,
        target: render::ChartTarget,
        set: &Arc<crate::chart_images::ChartImages>,
    ) -> Result<Option<skin_model::chart_image::ChartTable>, RenderError> {
        self.chart = None;
        let up = self.renderer.begin_chart_upload(target, set.fitted())?;
        self.chart = Some((up, Arc::clone(set)));
        Ok(None)
    }

    fn cancel_chart_images(&mut self) {
        self.chart = None;
    }

    fn wait_step(&mut self, timeout: Duration) -> Result<bool, RenderError> {
        self.renderer.wait_step(timeout)
    }

    fn cancel_bga_upload(&mut self) {
        self.renderer.cancel_bga_upload();
    }

    fn publish_bga(
        &mut self,
        key: Option<skin_model::bga::BgaKey>,
        entries: Vec<skin_model::bga::BgaEntry>,
    ) -> Result<std::sync::Arc<skin_model::bga::BgaTable>, render::BgaFault> {
        self.renderer.publish_bga(key, entries)
    }

    fn published_bga(
        &self,
        key: skin_model::bga::BgaKey,
    ) -> Option<std::sync::Arc<skin_model::bga::BgaTable>> {
        self.renderer.published_bga(key)
    }

    /// The chart is left: its array goes, and the manifest kept with it,
    /// its files closed.
    fn drop_bga(&mut self) {
        self.renderer.drop_bga();
        self.movies.forget_manifest();
    }

    fn write_result_chart(
        &mut self,
        target: render::ResultChartTarget,
        images: [Option<&skin_model::chart_image::Fitted>; 3],
        set: u64,
    ) -> Result<skin_model::chart_image::ChartTable, RenderError> {
        self.renderer.write_result_chart(target, images, set)
    }

    fn invalidate_chart_images(&mut self) {
        self.renderer.invalidate_chart_images();
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn chart_key(&self) -> Option<skin_model::chart_image::ChartKey> {
        self.renderer.chart_key()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn pool(&self) -> Option<render::PoolLayout> {
        self.renderer.pool()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn pool_table(
        &self,
        generation: u64,
        slot: u16,
    ) -> Option<skin_model::chart_image::ChartTable> {
        self.renderer.pool_table(generation, slot)
    }

    fn write_pool_slot(
        &mut self,
        generation: u64,
        slot: u16,
        [stage, banner]: [Option<&skin_model::chart_image::Fitted>; 2],
    ) -> Result<(), render::PoolWriteError> {
        self.renderer.write_pool(generation, slot, stage, banner)
    }

    fn regrow_pool(&mut self) {
        let _ = self.renderer.regrow_pool();
    }

    /// Stages `skin`'s chart-independent installation of `kind`,
    /// answering at once; a refusal on a healthy device
    /// ([`RenderError::is_refusal`]), the texels the screens share
    /// included, keeps every installation in use.
    fn install(
        &mut self,
        kind: ScreenKind,
        skin: &Arc<SkinBundle>,
        request: u64,
    ) -> Result<Preparation, RenderError> {
        match self.renderer.install(kind, skin, request) {
            Ok(_) => Ok(Preparation::Ready),
            Err(e) if e.is_refusal() => Ok(refusal(game::Chain(&e).to_string())),
            Err(e) => Err(e),
        }
    }

    fn install_stepped(
        &mut self,
        kind: ScreenKind,
        skin: &Arc<SkinBundle>,
        request: u64,
    ) -> Option<Result<Preparation, RenderError>> {
        match self.renderer.install_stepped(kind, skin, request) {
            Ok(Some(_)) => Some(Ok(Preparation::Ready)),
            Ok(None) => None,
            Err(e) if e.is_refusal() => Some(Ok(refusal(game::Chain(&e).to_string()))),
            Err(e) => Some(Err(e)),
        }
    }

    fn installation(&self, kind: ScreenKind) -> Option<Installation> {
        self.renderer.installation(kind)
    }

    fn restore(
        &mut self,
        kind: ScreenKind,
        installation: &Installation,
    ) -> Result<(), RenderError> {
        self.renderer.restore(kind, installation)
    }

    fn remove(&mut self, kind: ScreenKind) {
        // The movies of that skin's screen go before its installation.
        if self.movies.get().is_some_and(|(_, m)| m.kind() == kind) {
            self.movies.retire(&mut self.renderer);
        }
        self.renderer.remove(kind);
    }

    fn install_pages(
        &mut self,
        kind: ScreenKind,
        pages: &Arc<skin_model::PackedPages>,
        request: u64,
    ) -> Result<Preparation, RenderError> {
        match self.renderer.install_pages(kind, pages, request) {
            Ok(_) => Ok(Preparation::Ready),
            Err(e) if e.is_refusal() => Ok(refusal(game::Chain(&e).to_string())),
            Err(e) => Err(e),
        }
    }

    fn begin_pages(
        &mut self,
        pages: &Arc<skin_model::PackedPages>,
        ticket: u64,
    ) -> Result<Option<render::PagesBegun>, RenderError> {
        self.renderer.begin_pages(pages, ticket).map(Some)
    }

    fn publish_pages(&mut self) -> Option<u64> {
        self.renderer.publish_pages()
    }

    fn withdraw_pages(&mut self) -> Option<u64> {
        self.renderer.withdraw_pages()
    }

    fn take_result_release(&mut self) -> Option<[u64; 3]> {
        self.renderer
            .take_result_release()
            .then(|| self.renderer.release_figures())
    }

    fn wait_grant(&mut self, pace: std::time::Duration) -> Option<bool> {
        #[cfg(all(test, feature = "dev-tools"))]
        if let Some(g) = &self.grants {
            return Some(g.take(pace));
        }
        match self.renderer.wait_grant_or_pace(pace) {
            render::GrantWait::Granted => Some(true),
            render::GrantWait::Paced => Some(false),
            render::GrantWait::NoWaitable => None,
        }
    }

    fn restore_pages(
        &mut self,
        kind: ScreenKind,
        pages: &Arc<skin_model::PackedPages>,
    ) -> Result<(), RenderError> {
        self.renderer.restore_pages(kind, pages)
    }

    fn disable_result(&mut self) {
        self.renderer.disable_result();
    }

    fn installed_pages(&self, kind: ScreenKind) -> Option<Arc<skin_model::PackedPages>> {
        self.renderer.installed_pages(kind).cloned()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn retained_atlases(
        &self,
        kind: ScreenKind,
    ) -> [Option<skin_model::AtlasId>; render::RETAINED_ATLASES] {
        self.renderer.retained_atlases(kind)
    }

    fn menus(&self) -> u64 {
        self.renderer.menu_charges()
    }

    #[cfg(feature = "dev-tools")]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn entries_holding_pages(&self) -> [bool; render::RETIREMENT_ENTRIES] {
        self.renderer.entries_holding_pages()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn poll_completion(&mut self) -> Result<(), RenderError> {
        self.renderer.poll_completion()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn set_destroy_allowed(&mut self, allowed: bool) {
        self.renderer.set_destroy_allowed(allowed);
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn filled(&self) -> u32 {
        self.renderer.filled()
    }

    fn set_ticket_deadline(&mut self, deadline: bms_model::Deadline) {
        self.renderer.set_ticket_deadline(deadline);
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn creating(&self) -> bool {
        self.renderer.creating()
    }

    fn set_residency(
        &mut self,
        holder: render::ResidencyHolder,
        clock: std::sync::Arc<dyn bms_model::TimeSource>,
    ) {
        self.renderer.set_residency_holder(holder);
        self.renderer.set_deadline_clock(clock);
    }

    fn room_waits(&self, kind: ScreenKind, bundle: &Arc<SkinBundle>) -> bool {
        self.renderer.room_waits(kind, bundle)
    }

    fn play_releases_result(&self, bundle: &Arc<SkinBundle>) -> bool {
        self.renderer.play_releases_result(bundle)
    }

    fn pages_room_waits(&self, pages: &Arc<skin_model::PackedPages>) -> bool {
        self.renderer.pages_room_waits(pages)
    }

    fn array_creation(&self) -> Option<(&'static str, &'static str)> {
        Some(self.renderer.array_creation())
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn take_residency_line(&mut self) -> Option<render::ResidencyLine> {
        self.renderer.take_residency_line()
    }

    fn residency_pending(&self) -> Option<(usize, bms_model::TimeUs)> {
        self.renderer.residency_pending()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn destroy_due(&mut self, heavy: bool) -> render::Destroyed {
        self.renderer.destroy_due(heavy)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn due_heavy(&self) -> bool {
        self.renderer.due_heavy()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn pending_completion(&self) -> bool {
        self.renderer.pending_completion()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn pool_owed(&self) -> bool {
        self.renderer.pool_owed()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn make_owed_pool(&mut self) -> bool {
        self.renderer.make_owed_pool()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn take_handoff(&mut self) -> Option<render::Handoff> {
        self.renderer.take_handoff()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn return_handoff(&mut self, entry: usize, cpu: render::CpuParts) -> bool {
        self.renderer.return_handoff(entry, cpu)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn result_changes(&self) -> u64 {
        self.renderer.result_changes()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn heavy_ops(&self) -> render::HeavyOps {
        self.renderer.heavy_ops()
    }

    /// The frame latency waitable object signaled now, without waiting;
    /// never offscreen or minimized (design.md "Load Pipeline", the
    /// stalled boundary's grant check).
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn grant_ready(&self) -> bool {
        #[cfg(all(test, feature = "dev-tools"))]
        if let Some(g) = &self.grants {
            return g.take(std::time::Duration::ZERO);
        }
        self.paced() && !self.minimized() && self.renderer.wait_for_frame(0)
    }

    fn grant_probe(&self) -> Option<render::GrantProbe> {
        (self.paced() && !self.minimized())
            .then(|| self.renderer.grant_probe())
            .flatten()
    }

    fn loading_text_held(&self) -> bool {
        self.renderer.loading_text_in_hand().is_some()
    }

    fn drop_loading_text(&mut self) {
        if self.chosen.in_hand.take().is_some() {
            self.renderer.cancel_loading_text();
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn bga_in_use(&self) -> bool {
        self.renderer.bga_key().is_some()
    }

    fn prepare_result(
        &mut self,
        skin: &Arc<SkinBundle>,
        state: &mut skin_model::ResultScreen,
        view: &skin_model::ResultView,
        labels: &skin_model::ResultLabels,
    ) -> Result<Result<(), String>, RenderError> {
        if let Err(e) = skin.skin().update_result(state, view, labels) {
            return Ok(Err(e.to_string()));
        }
        match self.renderer.prepare_result_text(state) {
            Ok(()) => Ok(Ok(())),
            Err(e) if e.is_refusal() => Ok(Err(game::Chain(&e).to_string())),
            Err(e) => Err(e),
        }
    }

    fn install_creates(&self, kind: ScreenKind, skin: &Arc<SkinBundle>) -> bool {
        self.renderer.install_creates(kind, skin)
    }

    fn install_room(&self, kind: ScreenKind, skin: &Arc<SkinBundle>) -> bool {
        self.renderer.install_room(kind, skin)
    }

    fn take_page_font(&mut self) -> Option<PageFont> {
        match (self.fonts.take(), self.font_ahead.take()) {
            (Some(fonts), _) => Some(PageFont::Read(Box::new(fonts))),
            (None, Some(job)) => Some(PageFont::Reading(job)),
            (None, None) => None,
        }
    }

    fn give_page_font(&mut self, font: PageFont) {
        if self.fonts.is_some() {
            return;
        }
        match font {
            PageFont::Read(fonts) => {
                self.fonts = Some(*fonts);
                self.font_ahead = None;
            }
            PageFont::Reading(job) => {
                if self.font_ahead.is_none() {
                    self.font_ahead = Some(job);
                }
            }
        }
    }

    fn page_font_ready(&mut self) -> bool {
        self.font_now()
    }

    fn launch_holds(&self) -> bool {
        self.launch && self.sink.is_some()
    }

    fn read_font_ahead(&mut self) {
        if self.fonts.is_some() || self.font_ahead.is_some() || self.font_failed {
            return;
        }
        #[cfg(test)]
        let refused = FAIL_FONT_SPAWN.load(Ordering::SeqCst);
        #[cfg(not(test))]
        let refused = false;
        let (tx, job) = std::sync::mpsc::sync_channel(1);
        let spawned = if refused {
            Err(std::io::Error::other("a test's refused spawn"))
        } else {
            // The thread ends on its own once its read is sent.
            std::thread::Builder::new()
                .name("font".to_owned())
                .spawn(move || {
                    #[cfg(test)]
                    hold_font_read();
                    #[cfg(test)]
                    let fonts = if FAIL_FONT_READ.load(Ordering::SeqCst) {
                        Err(render::text::TextError::NoFamily {
                            family: "a test's failed read".to_owned(),
                        })
                    } else {
                        Fonts::runtime()
                    };
                    #[cfg(not(test))]
                    let fonts = Fonts::runtime();
                    let _ = tx.send(fonts);
                    // Counted once the read is in hand for the screen.
                    #[cfg(test)]
                    FONT_READS[1].fetch_add(1, Ordering::SeqCst);
                })
        };
        // A thread that could not be started is a failed read: latched
        // here, at the hold's start, so nothing tries it again for this
        // screen.
        match spawned {
            Ok(_) => self.font_ahead = Some(job),
            Err(e) => {
                crate::render_report::report(format_args!(
                    "render: the menu font's thread could not be started: {e}"
                ));
                self.font_failed = true;
            }
        }
    }

    fn begin_result_view(
        &mut self,
        skin: &Arc<SkinBundle>,
        state: &mut skin_model::ResultScreen,
        view: &skin_model::ResultView,
        labels: &skin_model::ResultLabels,
        target: render::ResultChartTarget,
        chart: Option<&Arc<crate::chart_images::ChartImages>>,
    ) -> Result<Result<Option<skin_model::chart_image::ChartTable>, String>, RenderError> {
        self.cancel_result_view();
        if let Err(e) = skin.skin().update_result(state, view, labels) {
            return Ok(Err(e.to_string()));
        }
        self.result_table = Some(match chart {
            None => Ok(skin_model::chart_image::ChartTable::ABSENT),
            Some(set) => match self
                .renderer
                .begin_result_chart(target, set.fitted(), set.id())
            {
                Ok(render::ResultChartBegin::Done(table)) => Ok(table),
                Ok(render::ResultChartBegin::Begun(up)) => {
                    self.result_chart = Some((up, Arc::clone(set)));
                    return self.begin_result_text(state);
                }
                Err(e) => Err(e),
            },
        });
        self.begin_result_text(state)
    }

    fn result_view_ready(
        &mut self,
        state: &mut skin_model::ResultScreen,
    ) -> Option<Result<Result<skin_model::chart_image::ChartTable, String>, RenderError>> {
        // Its images first, then its lines.
        if self.result_chart.is_some() || self.result_table.is_none() {
            return None;
        }
        let text = self.renderer.result_text_answer(state)?;
        let table = self.result_table.take()?;
        Some(match text {
            Err(e) if e.is_refusal() => Ok(Err(game::Chain(&e).to_string())),
            Err(e) => Err(e),
            Ok(()) => crate::render_side::chart_absent(table).map(Ok),
        })
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn delay_steps(&mut self, delay: Option<std::time::Duration>) {
        self.renderer.delay_steps(delay);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn set_slice_clock(&mut self, clock: Option<std::sync::Arc<dyn bms_model::TimeSource>>) {
        self.renderer.override_slice_clock(clock);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn refuse_next_step(&mut self) {
        self.renderer.refuse_next_step();
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn steps_logged(&self) -> (Vec<u64>, usize) {
        let (log, logged) = self.renderer.step_log();
        (log.to_vec(), logged)
    }

    fn cancel_result_view(&mut self) {
        self.result_chart = None;
        self.result_table = None;
        self.renderer.cancel_result_text();
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn install_result_text(&mut self) -> bool {
        self.renderer.install_staged_result_text()
    }

    fn prepare_result_strip(&mut self, which: usize, lines: &[&str]) -> Result<(), RenderError> {
        // The font not read yet: the slot draws no line until it is, and
        // its lines are laid out then; never a read or a wait for the
        // font's thread here (design.md "Rendering and Skins", the
        // result's hold). A failed read leaves the strip out.
        if let Some(l) = self.laid_strip.get_mut(which) {
            l.clear();
        }
        if !self.font_now() {
            if let Some(o) = self.owed_strip.get_mut(which) {
                *o = (!self.font_failed).then(|| lines.iter().map(|l| (*l).to_owned()).collect());
            }
            if let Some((_, n)) = self.result_strip.get_mut(which) {
                *n = 0;
            }
            return Ok(());
        }
        if let Some(o) = self.owed_strip.get_mut(which) {
            *o = None;
        }
        let Some(fonts) = &mut self.fonts else {
            return Ok(());
        };
        let page = MenuPage {
            lines: lines
                .iter()
                .map(|l| MenuLine {
                    text: (*l).to_owned(),
                    style: LineStyle::Notice,
                })
                .collect(),
            caret: None,
        };
        let (blocks, _) = lay_out(fonts, &page, LEFT, TOP);
        let refs: Vec<&TextBlock> = blocks.iter().collect();
        let Some((text, n)) = self.result_strip.get_mut(which) else {
            return Ok(());
        };
        let text = text.get_or_insert_with(|| MenuText::new(&self.renderer));
        text.prepare(&self.renderer, fonts, &refs)?;
        *n = lines.len().min(PAGE_LINES);
        if let Some(l) = self.laid_strip.get_mut(which) {
            *l = lines.iter().map(|l| (*l).to_owned()).collect();
        }
        Ok(())
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn use_result_strip(&mut self, which: usize) {
        if let [drawn, rest @ ..] = &mut self.result_strip
            && let Some(slot) = which.checked_sub(1).and_then(|i| rest.get_mut(i))
        {
            std::mem::swap(drawn, slot);
        }
        if let [drawn, rest @ ..] = &mut self.owed_strip
            && let Some(slot) = which.checked_sub(1).and_then(|i| rest.get_mut(i))
        {
            std::mem::swap(drawn, slot);
        }
        if let [drawn, rest @ ..] = &mut self.laid_strip
            && let Some(slot) = which.checked_sub(1).and_then(|i| rest.get_mut(i))
        {
            std::mem::swap(drawn, slot);
        }
    }

    fn settle_result_strips(&mut self) -> Result<(), RenderError> {
        if self.owed_strip.iter().all(Option::is_none) || !self.font_now() {
            if self.font_failed {
                self.owed_strip = [None, None, None];
            }
            return Ok(());
        }
        for which in 0..self.owed_strip.len() {
            if let Some(lines) = self.owed_strip.get_mut(which).and_then(Option::take) {
                let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
                self.prepare_result_strip(which, &refs)?;
            }
        }
        Ok(())
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn build_result(
        &mut self,
        state: &mut skin_model::ResultScreen,
        frame: &skin_model::ResultFrame<'_>,
    ) -> Result<(), BuildError> {
        #[cfg(all(test, feature = "dev-tools"))]
        self.probe_alloc();
        // The skin's outro plays without the strip over it.
        self.result_outro = frame.timers.fadeout.is_some_and(|f| f <= frame.now);
        let lines = self.result_strip();
        let mut sprites = [Sprite::default(); render::RESULT_STRIP_SPRITES];
        let n = result_strip_sprites(lines, &mut sprites);
        self.renderer
            .build_result(state, frame, sprites.get(..n).unwrap_or_default())
    }

    fn submit_result(&mut self) -> Result<FrameTiming, RenderError> {
        self.movies.drawn(Drawn::Other, &mut self.renderer);
        let lines = self.result_strip();
        let timing = match self.result_strip.first().and_then(|(t, _)| t.as_ref()) {
            Some(t) if lines > 0 => self.renderer.submit_result(&[t]),
            _ => self.renderer.submit_result(&[]),
        }?;
        self.shown(&timing);
        Ok(timing)
    }

    fn decision_rows(&self) -> Option<Result<render::RowPlan, RenderError>> {
        self.renderer.decision_rows()
    }

    fn write_decision_labels(&mut self, store: &mut render::LabelStore) -> render::FillStep {
        self.renderer.write_decision_labels(store)
    }

    fn settle_decision_labels(
        &mut self,
        store: &mut render::LabelStore,
    ) -> Result<render::Settled, RenderError> {
        self.renderer.settle_decision_labels(store)
    }

    fn restore_decision_labels(
        &mut self,
        store: &mut render::LabelStore,
        slot: usize,
        staged: render::StagedLabels,
    ) -> Result<(), RenderError> {
        // Not restoring at that generation: nothing was written, and the
        // slot's content stays undrawable.
        match self.renderer.restore_decision_labels(store, slot, staged)? {
            true => Ok(()),
            false => Err(RenderError::LabelRegion { needed: 0, band: 0 }),
        }
    }

    fn watch_completion(&self) -> Arc<AtomicBool> {
        self.renderer.watch_completion()
    }

    fn device_lost(&self) -> bool {
        self.renderer.device_lost()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn build_decision(
        &mut self,
        dec: &mut skin_model::DecisionScreen,
        labels: skin_model::DecisionLabels<'_>,
        frame: &skin_model::DecisionFrame<'_>,
    ) -> Result<(), BuildError> {
        #[cfg(all(test, feature = "dev-tools"))]
        self.probe_alloc();
        self.renderer.build_decision(dec, labels, frame)
    }

    fn submit_decision(&mut self) -> Result<FrameTiming, RenderError> {
        self.movies.drawn(Drawn::Other, &mut self.renderer);
        let timing = self.renderer.submit_decision(&[])?;
        self.shown(&timing);
        Ok(timing)
    }

    #[cfg(feature = "dev-tools")]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn allocate_in_next_decision(&mut self, refuse: bool) {
        self.renderer.allocate_in_next_decision(refuse);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn decision_fault(&mut self, settle: bool) {
        if settle {
            self.renderer.fail_next_decision_settle();
        } else {
            self.renderer.refuse_next_decision();
        }
    }

    #[cfg(feature = "dev-tools")]
    fn atlas_uploads(&self) -> u64 {
        self.renderer.atlas_uploads()
    }

    #[cfg(feature = "dev-tools")]
    fn take_upload_timing(&mut self) -> Option<render::UploadTiming> {
        self.renderer.take_upload_timing()
    }

    #[cfg(feature = "dev-tools")]
    fn adapter(&self) -> Option<&render::AdapterInfo> {
        Some(self.renderer.gpu().adapter())
    }

    #[cfg(feature = "dev-tools")]
    fn debug_cleared(&self) -> bool {
        self.renderer.debug_cleared()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn result_quads(&self) -> Option<Vec<skin_model::Quad>> {
        self.renderer.result_quads()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn result_strip(&self) -> usize {
        MenuScreen::result_strip(self)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn refuse_next_result(&mut self, text: bool) {
        self.renderer.refuse_next_result(text);
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn wait(&self) -> bool {
        #[cfg(all(test, feature = "dev-tools"))]
        if let Some(g) = &self.grants {
            return g.take(std::time::Duration::from_millis(100));
        }
        self.renderer.wait_for_frame(100)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn paced(&self) -> bool {
        #[cfg(all(test, feature = "dev-tools"))]
        if self.grants.is_some() {
            return true;
        }
        self.renderer.has_frame_waitable()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn build(&mut self, f: &render::FrameInput<'_>) -> Result<(), skin_model::BuildError> {
        self.renderer.build(f)
    }

    /// The movies' admission boundary, before the frame's grant: the set
    /// held, whichever screen's, has its lost movies' planes released and
    /// its live ones admitted ([`crate::movie_frame::Movies::admit`]).
    fn movie_boundary(&mut self) {
        if let Some((_, m)) = self.movies.get_mut() {
            m.movies
                .admit(&mut self.renderer, std::time::Instant::now());
        }
    }

    /// The movies' admission turn after a frame: the set held, whichever
    /// screen's, admits a live movie that waited a turn
    /// ([`crate::movie_frame::Movies::turn`]).
    fn movie_turn(&mut self) {
        if let Some((_, m)) = self.movies.get_mut() {
            m.movies.turn(&mut self.renderer, std::time::Instant::now());
        }
    }

    fn abandon(&mut self, request: u64) {
        self.movies.abandon(request, &mut self.renderer);
    }

    fn begin_play(&mut self) {
        self.movies.begin_play(&mut self.renderer);
    }

    /// The play frame's movie hook at `at` on the frame clock
    /// ([`crate::movie_frame`]): the play skin's movies' shows for the
    /// build that follows.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn movie_frame(&mut self, at: i64, chart: crate::movie_frame::ChartAt) {
        let shows = self.play_movies(at, chart);
        self.renderer.set_play_movies(shows);
    }

    fn chart_manifest(&mut self, generation: u64, manifest: crate::bga::Manifest) {
        self.chart_manifest_at(generation, manifest, std::time::Instant::now());
    }

    fn bga_generation(&mut self, generation: u64) {
        self.bga_now = generation;
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn draw(&mut self) -> Result<FrameTiming, RenderError> {
        let timing = self.renderer.submit();
        let Ok(timing) = timing else {
            self.movies_unhooked();
            return timing;
        };
        self.movies_presented(&timing);
        self.shown(&timing);
        Ok(timing)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn statistics(&self) -> Option<render::measure::FrameStatistics> {
        self.renderer.frame_statistics()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn presentation(&self) -> Option<render::measure::Presentation> {
        self.renderer.presentation()
    }

    fn text(&mut self, lines: &[&str]) -> Result<bool, RenderError> {
        self.text_frame(lines).map(|t| t.presented())
    }

    fn text_frame(&mut self, lines: &[&str]) -> Result<FrameTiming, RenderError> {
        self.movies.drawn(Drawn::Other, &mut self.renderer);
        let timing = self.renderer.text_frame(lines)?;
        self.shown(&timing);
        Ok(timing)
    }

    fn end(&mut self, page: &crate::render_side::EndPage) -> Result<FrameOutcome, RenderError> {
        self.movies.drawn(Drawn::Other, &mut self.renderer);
        let timing = self
            .renderer
            .result_frame(&page.lines, page.graphs.as_deref())?;
        self.shown(&timing);
        Ok(timing.outcome)
    }

    fn splash(&mut self, alpha: u8, step: &str) -> Option<Result<FrameOutcome, RenderError>> {
        self.sink.as_ref()?;
        self.movies.drawn(Drawn::Other, &mut self.renderer);
        Some(if self.fonts.is_some() {
            self.fade_splash(alpha, step)
                .and_then(|()| self.splash_frame())
        } else {
            // A screen for plays only: black, so the window shows.
            self.renderer.text_frame(&[]).map(|t| {
                self.shown(&t);
                t.outcome
            })
        })
    }

    /// The skin's loading frame `frame`, then the lines over it. The
    /// chosen chart's text is brought to the lifetime's state `update`
    /// ([`chosen_text`](Self::chosen_text)) and the lines are laid out
    /// before the frame is built, outside its work.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn loading(
        &mut self,
        page: &MenuPage,
        update: Option<&LoadingUpdate>,
        changed: bool,
        frame: &LoadingFrame<'_>,
    ) -> Result<Result<FrameTiming, BuildError>, RenderError> {
        self.loading_on(LoadingOn::Installed, page, update, changed, frame)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn loading_staged(
        &mut self,
        page: &MenuPage,
        update: Option<&LoadingUpdate>,
        changed: bool,
        frame: &LoadingFrame<'_>,
        token: PreparedToken,
    ) -> Result<Result<FrameTiming, BuildError>, RenderError> {
        self.loading_on(LoadingOn::Staged(token), page, update, changed, frame)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn staged_token(&self) -> Option<PreparedToken> {
        self.renderer.staged_ready()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn staged_any(&self) -> Option<PreparedToken> {
        self.renderer.staged()
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn staged_drawable(&self) -> Option<PreparedToken> {
        self.renderer.staged_drawable()
    }

    fn stage_early(
        &mut self,
        bundle: &Arc<SkinBundle>,
        request: u64,
    ) -> Result<Option<PreparedToken>, RenderError> {
        self.renderer.stage_early(bundle, request)
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn early_room(&self, bundle: &Arc<SkinBundle>) -> render::EarlyRoom {
        self.renderer.early_room(bundle)
    }

    fn release_result_deferred(&mut self, bundle: &SkinBundle) -> Result<(), RenderError> {
        self.renderer.release_result_deferred(bundle)
    }

    fn adopt_attempt(
        &mut self,
        early: u64,
        request: u64,
        a: &AttemptInput<'_>,
    ) -> Result<bool, RenderError> {
        // The staged loading text's record is keyed by the installation
        // and resources, which the adoption keeps: it stays settled.
        self.renderer.adopt_staging(early, request, a)
    }

    fn discard_token(&mut self, token: PreparedToken) {
        if self.renderer.staged() == Some(token) {
            self.renderer.discard();
        }
        self.movies.cancel(Some(token.request), &mut self.renderer);
        if self.movie_wait == Some(token.request) {
            self.movie_wait = None;
        }
    }

    /// The cleared canvas with the load's lines where a skin's loading
    /// frame has them; no skin's frame.
    fn pending_loading(
        &mut self,
        page: &MenuPage,
        changed: bool,
    ) -> Result<FrameTiming, RenderError> {
        self.movies.drawn(Drawn::Other, &mut self.renderer);
        if changed || self.stale || self.text.is_none() {
            self.prepare(page, LOADING_LEFT, LOADING_TOP)?;
        }
        let Some(text) = &self.text else {
            return Err(RenderError::OtherRenderersText);
        };
        let timing = self.renderer.menu_frame(|_| {}, text)?;
        self.shown(&timing);
        Ok(timing)
    }

    fn menu(&mut self, page: &MenuPage, changed: bool) -> Result<FrameTiming, RenderError> {
        self.movies.drawn(Drawn::Other, &mut self.renderer);
        let timing = self.menu_frame(page, changed)?;
        self.shown(&timing);
        Ok(timing)
    }

    /// The skin installed for selection draws `u` with `logic` at `now`
    /// with the readouts `app`, the strip over it; without one (or with a
    /// state of another installation) the page draws. A refusal of the
    /// skin's text or frame, a readout out of range among it, draws the
    /// page prepared with the update in the same frame, which prepares
    /// nothing more.
    fn selection(
        &mut self,
        u: &SelectionUpdate,
        logic: Option<&mut SelectionLogic>,
        changed: bool,
        now: bms_model::TimeUs,
        app: skin_model::AppReadouts,
    ) -> Result<SelectionDrawn, RenderError> {
        let installed = self.renderer.selection_bundle().cloned();
        let logic = logic.filter(|l| installed.is_some_and(|b| Arc::ptr_eq(&b, &l.bundle)));
        let Some(logic) = logic else {
            // Selection entered on its built-in page: a committed play left
            // before READY and a skinned entry's set both end here.
            self.movies
                .drawn(Drawn::BuiltInSelection, &mut self.renderer);
            // A page laid out for the skin's screen sent no caret: it is
            // laid out again with its own.
            let changed = changed || self.selection_key.take().is_some();
            let timing = self.menu(&u.page, changed)?;
            return Ok(SelectionDrawn {
                timing,
                refused: None,
                skinned: false,
            });
        };
        self.enter_selection_movies(&logic.bundle, u.lifetime);
        let timers = u.events.timers();
        // What the skin reads of the frame, frozen for a test device's
        // shots (dev-tools, `--dev-freeze-skin-clock`).
        #[cfg(feature = "dev-tools")]
        let (now, timers, app) = crate::dev::skin_clock::apply(now, timers, app);
        let refused = match self.prepare_selection(u, logic, changed)? {
            // The frame's timers, then the runtime over that state, then
            // the build from it (docs/stage3.md S7-07).
            Ok(()) => match crate::screens::selection_visit(
                &mut logic.script,
                logic.bundle.skin(),
                &mut logic.sel,
                now,
                &timers,
                &app,
            ) {
                Ok(stop) => {
                    if let Some(stop) = stop {
                        self.script_stopped(u, logic, stop)?;
                    }
                    let shows = self.selection_movies(now);
                    logic.sel.set_movies(shows);
                    self.build_selection_frame(u, logic, now, app)
                        .err()
                        .map(|e| e.to_string())
                }
                Err(e) => Some(e.to_string()),
            },
            Err(why) => Some(why),
        };
        if refused.is_some() {
            // The page prepared with the update draws, its caret with it
            // in place of the strip's: laid out now when the selection was
            // prepared ahead without it.
            self.selection_key = None;
            if std::mem::take(&mut self.page_owed) {
                self.page_caret = self.prepare_page(&u.page, LEFT, TOP)?;
            }
            self.send(self.page_caret);
            let timing = self.menu_frame(&u.page, false)?;
            self.movies_presented(&timing);
            self.shown(&timing);
            return Ok(SelectionDrawn {
                timing,
                refused,
                skinned: false,
            });
        }
        let drawn = self.strip.as_ref().filter(|_| self.strip_lines > 0);
        #[cfg(all(test, feature = "dev-tools"))]
        {
            self.strip_shown.1 = drawn.is_some();
        }
        let timing = match drawn {
            Some(t) => self.renderer.submit_selection(&[t]),
            None => self.renderer.submit_selection(&[]),
        }?;
        self.movies_presented(&timing);
        self.shown(&timing);
        Ok(SelectionDrawn {
            timing,
            refused: None,
            skinned: true,
        })
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn selection_requests(&self) -> (Vec<String>, usize) {
        let (lines, rasterized) = self.renderer.selection_requests();
        (lines.to_vec(), rasterized)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn selection_strip(&self) -> (Vec<String>, bool) {
        self.strip_shown.clone()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn selection_quads(&self) -> Option<Vec<skin_model::Quad>> {
        self.renderer.selection_quads()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn selection_observations(&self) -> Option<Vec<skin_model::ElementObservation>> {
        self.renderer.selection_observations()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn selection_views(&self) -> u64 {
        self.selection_views
    }

    #[cfg(all(test, feature = "dev-tools"))]
    fn selection_layouts(&self) -> [u64; 2] {
        [self.pages_laid, self.strip_texts_made]
    }

    fn begin_selection_prefetch(
        &mut self,
        update: &SelectionUpdate,
        logic: &mut SelectionLogic,
    ) -> bool {
        let installed = self
            .renderer
            .selection_bundle()
            .is_some_and(|b| Arc::ptr_eq(b, &logic.bundle));
        if !installed {
            return false;
        }
        let skin = Arc::clone(logic.bundle.skin());
        if skin
            .update_selection(&mut logic.sel, &update.view, &update.labels)
            .is_err()
        {
            return false;
        }
        if !self
            .renderer
            .begin_selection_text(&mut logic.sel, &logic.bundle)
        {
            return false;
        }
        // The strip's text, made now whatever lines the entry's strip has,
        // so its first frame, of whichever revision names the entry, only
        // lays them out.
        if self.strip.is_none() {
            self.strip = Some(MenuText::new(&self.renderer));
        }
        true
    }

    fn selection_prefetch_ready(&self) -> bool {
        self.renderer.selection_text_ready()
    }

    fn selection_prefetch_lost(&self) -> bool {
        self.renderer.selection_text_lost()
    }

    fn adopt_selection_prefetch(
        &mut self,
        update: &SelectionUpdate,
        logic: &mut SelectionLogic,
    ) -> bool {
        self.adopted = None;
        // Only an update naming the prepared entry takes it.
        let Some(prepared) = update.prefetched else {
            return false;
        };
        if !self.renderer.adopt_selection_text(&mut logic.sel) {
            return false;
        }
        let key = SelectionKey {
            device: self.renderer.device_generation(),
            target: self.renderer.target(),
            lifetime: update.lifetime,
            revision: update.revision,
            state: logic.id,
        };
        self.adopted = Some((key.entry(), prepared));
        true
    }

    fn cancel_selection_prefetch(&mut self) {
        self.renderer.cancel_selection_text();
    }

    /// A new size invalidates the text prepared: the page shown, or the
    /// launch screen, is prepared again before its next frame.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn resize(&mut self, width: u32, height: u32) {
        let before = self.renderer.target();
        self.renderer.resize(width, height);
        if self.renderer.target() != before {
            self.stale = true;
            if let Some(splash) = &mut self.splash {
                splash.alpha = None;
            }
            // The strip's glyphs were placed for the old target: each
            // slot's lines are owed again, drawing none until laid out for
            // this one ([`Screen::settle_result_strips`]).
            for ((text, n), (owed, laid)) in self
                .result_strip
                .iter_mut()
                .zip(self.owed_strip.iter_mut().zip(self.laid_strip.iter_mut()))
            {
                if text.is_some() && *n > 0 && owed.is_none() {
                    *owed = Some(std::mem::take(laid));
                    *n = 0;
                }
            }
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn target(&self) -> [u32; 2] {
        self.renderer.target()
    }

    fn atlas_limits(&self) -> Option<skin_model::AtlasLimits> {
        Some(self.renderer.atlas_limits())
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn minimized(&self) -> bool {
        self.renderer.is_minimized()
    }

    #[cfg(feature = "dev-tools")]
    fn present_stamps(&self) -> Option<render::PresentStamps> {
        self.renderer.present_stamps()
    }

    #[cfg(feature = "dev-tools")]
    fn read_back(&self) -> Option<(u32, u32, Vec<u8>)> {
        let (w, h) = self.renderer.size();
        let pixels = self.renderer.read_back();
        (!pixels.is_empty()).then_some((w, h, pixels))
    }

    #[cfg(feature = "dev-tools")]
    fn display_list(&self) -> Option<skin_model::DisplayList> {
        self.renderer.display_list()
    }
}

impl MenuScreen {
    /// Prepares the launch screen at opacity `alpha`, laid out the first
    /// time only and prepared again only when `alpha` changed.
    fn fade_splash(&mut self, alpha: u8, step: &str) -> Result<(), RenderError> {
        let Some(fonts) = self.fonts.as_mut() else {
            return Ok(());
        };
        let splash = self.splash.get_or_insert_with(|| Splash::new(fonts));
        let restep = splash.step_text != step;
        if splash.alpha == Some(alpha) && !restep {
            return Ok(());
        }
        // A new step is laid out once, as it comes.
        if restep {
            splash.step_text.clear();
            splash.step_text.push_str(step);
            splash.step =
                (!step.is_empty()).then(|| centered(fonts, step, STEP_TOP, STEP_SIZE, STEP_COLOR));
        }
        splash.name.set_alpha(alpha);
        splash.version.set_alpha(alpha);
        if let Some(line) = &mut splash.step {
            line.set_alpha(alpha);
        }
        let text = self
            .text
            .get_or_insert_with(|| MenuText::new(&self.renderer));
        match &splash.step {
            Some(line) => text.prepare(
                &self.renderer,
                fonts,
                &[&splash.name, &splash.version, line],
            )?,
            None => text.prepare(&self.renderer, fonts, &[&splash.name, &splash.version])?,
        }
        splash.alpha = Some(alpha);
        self.stale = false;
        // The page prepared before, if any, is gone from the text.
        self.cursor = None;
        self.underline = None;
        Ok(())
    }

    /// Draws the launch screen as last prepared, and says what became of
    /// the frame.
    fn splash_frame(&mut self) -> Result<FrameOutcome, RenderError> {
        let Some(text) = &self.text else {
            return Err(RenderError::OtherRenderersText);
        };
        let timing = self.renderer.menu_frame(|_| {}, text)?;
        self.shown(&timing);
        Ok(timing.outcome)
    }

    /// Draws `page`, laid out again when `changed`.
    fn menu_frame(&mut self, page: &MenuPage, changed: bool) -> Result<FrameTiming, RenderError> {
        if changed || self.stale || self.text.is_none() {
            self.prepare(page, LEFT, TOP)?;
        }
        let start = self.build_page_frame();
        let Some(text) = &self.text else {
            return Err(RenderError::OtherRenderersText);
        };
        self.renderer.submit_menu(start, text)
    }

    /// The app's share of a frame of the page prepared last: its cursor
    /// and composition sprites staged, with no call into wgpu. Allocates
    /// nothing. Returns when the frame's work began.
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn build_page_frame(&mut self) -> std::time::Instant {
        #[cfg(all(test, feature = "dev-tools"))]
        self.probe_alloc();
        let cursor = self.cursor;
        let underline = self.underline;
        self.renderer.build_menu(|b| {
            if let Some(i) = cursor {
                b.push(
                    Blend::Alpha,
                    Sprite {
                        rect: [LEFT - 20.0, line_top(i) - 3.0, 1_840.0, LINE_STEP - 2.0],
                        uv: solid_uv(),
                        color: [0.15, 0.3, 0.6, 1.0],
                        ..Sprite::default()
                    },
                );
            }
            if let Some(rect) = underline {
                b.push(
                    Blend::Alpha,
                    Sprite {
                        rect,
                        uv: solid_uv(),
                        color: [1.0; 4],
                        ..Sprite::default()
                    },
                );
            }
        })
    }

    /// Allocates once when the probe is set (tests): the positive control
    /// of the allocation guards over a frame's app work.
    #[cfg(all(test, feature = "dev-tools"))]
    fn probe_alloc(&self) {
        if self.alloc_probe {
            drop(std::hint::black_box(Box::new(0_u8)));
        }
    }

    /// A skinned selection frame of `u` with `logic` at `now` for the
    /// allocation guards outside this module (tests): its preparation
    /// (`changed` as [`selection`](Screen::selection) takes it), the app's
    /// build ([`build_selection_frame`](Self::build_selection_frame)) and
    /// the GPU submission. Returns the build's allocations alone.
    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn selection_build_count(
        &mut self,
        u: &SelectionUpdate,
        logic: &mut SelectionLogic,
        changed: bool,
        now: bms_model::TimeUs,
    ) -> u64 {
        use crate::alloc_count::this_thread;
        self.prepare_selection(u, logic, changed).unwrap().unwrap();
        let before = this_thread();
        self.build_selection_frame(u, logic, now, skin_model::AppReadouts::LAUNCH)
            .unwrap();
        let built = this_thread() - before;
        self.renderer.submit_selection(&[]).unwrap();
        built
    }
}

#[cfg(test)]
#[cfg(feature = "dev-tools")]
pub(crate) mod movie_tests;

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    /// #650: the loading text settled for one lifetime's revision on the
    /// installed skin stands for that frame's request only: a frame of
    /// another lifetime, of a newer revision of the same lifetime (an
    /// update taken after the pass asked), or of a staging, finds it
    /// unsettled until its own text is asked and installed, so the skin
    /// never draws that frame with empty or older slots (design.md
    /// "Rendering and Skins", chosen-chart text).
    // Revert: `text_settled` answers whether the request last asked is
    // settled, whatever it was for -> lifetime 2 reads settled; without
    // its revision check -> revision 2 of lifetime 1 reads settled.
    #[test]
    fn settled_text_stands_only_for_its_own_lifetime_revision_and_installation() {
        use crate::render_side::Screen as _;

        #[cfg(feature = "dev-tools")]
        let _turn = crate::warp_turn::take();
        let r = render::Renderer::new(
            render::Target::Offscreen {
                width: 1_920,
                height: 1_080,
            },
            render::AdapterChoice::Warp,
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (skin, _text) = crate::render_decl::bundle(
            &r,
            dir.path(),
            &crate::render_decl::Look {
                chart_text: true,
                ..crate::render_decl::Look::left([255, 0, 0, 255])
            },
        );
        let mut s = super::MenuScreen::new(r, None);
        assert_eq!(
            s.install(skin_model::ScreenKind::Play, &skin, 1).unwrap(),
            game::Preparation::Ready
        );
        s.commit(render::PreparedToken {
            request: 1,
            device: s.renderer.device_generation(),
            kind: skin_model::ScreenKind::Play,
        })
        .unwrap();
        // No request asked yet: nothing stands for lifetime 1.
        assert!(!s.text_settled(1, Some(1), None));
        let chart = Arc::new(crate::loading_text::ChosenChart {
            title: Some("T".to_owned()),
            artist: Some("x".to_owned()),
            ..crate::loading_text::ChosenChart::default()
        });
        s.loading_text(1, 1, &chart, None);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !s.text_settled(1, Some(1), None) {
            assert!(std::time::Instant::now() < end, "never settled");
            let _ = s.upload_boundary(&mut || false, render::UPLOAD_TIME_SLICE);
            s.wait_step(std::time::Duration::from_millis(10)).unwrap();
        }
        assert!(
            !s.text_settled(2, Some(1), None),
            "lifetime 1's text stood for 2"
        );
        assert!(
            !s.text_settled(1, Some(2), None),
            "revision 1's text stood for revision 2"
        );
        assert!(
            !s.text_settled(1, None, None),
            "a request stood for a frame with no state"
        );
        let staged = render::PreparedToken {
            request: 9,
            device: s.renderer.device_generation(),
            kind: skin_model::ScreenKind::Play,
        };
        // A token the renderer does not hold names no installation: no
        // text to wait for.
        assert!(s.text_settled(1, Some(1), Some(staged)));
        // Revision 2's own request settles it, and revision 1 no longer
        // stands.
        s.loading_text(1, 2, &chart, None);
        while !s.text_settled(1, Some(2), None) {
            assert!(std::time::Instant::now() < end, "revision 2 never settled");
            let _ = s.upload_boundary(&mut || false, render::UPLOAD_TIME_SLICE);
            s.wait_step(std::time::Duration::from_millis(10)).unwrap();
        }
        assert!(!s.text_settled(1, Some(1), None));
    }

    /// The ticket deadlines the render loop sets are read on the clock it
    /// gives the screen as it is made, whatever the renderer's own slice
    /// clock reads: a screen made long into a run times a ticket out at
    /// its deadline.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_ticket_deadline_is_read_on_the_loops_clock() {
        use bms_model::{Deadline, TimeSource, TimeUs, VirtualClock};

        use crate::render_side::Screen as _;

        let bundle = crate::render_side::tests::bundle();
        let r = render::Renderer::new(
            render::Target::Offscreen {
                width: 64,
                height: 64,
            },
            render::AdapterChoice::Warp,
        )
        .unwrap();
        let mut s = super::MenuScreen::new(r, None);
        let _fake = s.renderer.use_fake_residency();
        let clock = Arc::new(VirtualClock::new(TimeUs(600_000_000)));
        s.set_residency(
            render::ResidencyHolder::default(),
            Arc::clone(&clock) as Arc<dyn TimeSource>,
        );
        s.set_ticket_deadline(Deadline::after(clock.now(), render::CREATE_BOUND));
        assert!(matches!(
            s.begin_pages(bundle.atlas_pages(), 1),
            Ok(Some(render::PagesBegun::Begun))
        ));
        assert_eq!(s.renderer.pages_in_hand(), Some(1));
        clock.advance(TimeUs(render::CREATE_BOUND.0 + 1));
        let _ = s.renderer.poll_creations_now();
        assert_eq!(s.renderer.pages_in_hand(), None, "past its deadline");
    }

    /// A request installed or refused needs nothing; in the place its
    /// text was installed for, only the changed fields are cleared and
    /// prepared; for another installation, size or lifetime, or with
    /// what the slots hold unknown, every slot is cleared, so a field
    /// that became unavailable never draws from what they kept.
    #[test]
    fn a_request_clears_what_it_cannot_vouch_for() {
        use std::sync::Arc;

        use skin_model::{TextField, TextSlots};

        use super::{AskedText, TextPlan, text_plan};
        use crate::loading_text::ChosenChart;

        let chart = |artist: Option<&str>| {
            Arc::new(ChosenChart {
                title: Some("T".to_owned()),
                artist: artist.map(str::to_owned),
                ..ChosenChart::default()
            })
        };
        let asked = |key: u64, target: [u32; 2], revision: u64, artist: Option<&str>| AskedText {
            key,
            target,
            lifetime: 1,
            revision,
            chart: chart(artist),
        };
        let full = [1_920, 1_080];
        let installed = asked(1, full, 1, Some("x"));
        let all = TextPlan::Prepare(TextSlots::ALL);
        assert_eq!(
            text_plan(Some(&installed), None, &installed.clone()),
            TextPlan::Keep
        );
        let artist = TextSlots::field(TextField::Artist);
        assert_eq!(
            text_plan(Some(&installed), None, &asked(1, full, 2, None)),
            TextPlan::Prepare(artist)
        );
        // Another size, another installation, nothing known.
        assert_eq!(
            text_plan(Some(&installed), None, &asked(1, [960, 540], 2, None)),
            all
        );
        assert_eq!(
            text_plan(Some(&installed), None, &asked(2, full, 1, Some("x"))),
            all
        );
        assert_eq!(text_plan(None, None, &asked(1, full, 2, None)), all);
        // A refused request is not asked again; the next one is.
        let refused = asked(1, full, 2, Some("y"));
        assert_eq!(
            text_plan(None, Some(&refused), &refused.clone()),
            TextPlan::Keep
        );
        assert_eq!(
            text_plan(None, Some(&refused), &asked(1, full, 3, Some("y"))),
            all
        );
    }

    /// B4c: a text refused for the current request counts as current, so
    /// the skin draws without it; one refused for another target (a
    /// resize since), installation or revision does not.
    // Revert: `same_request` dropped from the refusal's check -> a refusal
    // for another target counts as current.
    #[test]
    fn a_refusal_counts_only_for_its_own_request() {
        use super::{AskedText, text_settled};
        use crate::loading_text::ChosenChart;

        let chart = Arc::new(ChosenChart::default());
        let asked = |key: u64, target: [u32; 2], revision: u64| AskedText {
            key,
            target,
            lifetime: 1,
            revision,
            chart: Arc::clone(&chart),
        };
        let full = [1_920, 1_080];
        let current = asked(1, full, 1);
        assert!(text_settled(Some(&current), None, Some(&current.clone())));
        assert!(!text_settled(
            Some(&current),
            None,
            Some(&asked(1, [960, 540], 1))
        ));
        assert!(!text_settled(
            Some(&current),
            None,
            Some(&asked(2, full, 1))
        ));
        assert!(!text_settled(
            Some(&current),
            None,
            Some(&asked(1, full, 2))
        ));
        assert!(text_settled(Some(&current), Some(&current.clone()), None));
        assert!(!text_settled(Some(&current), None, None));
        assert!(text_settled::<u64>(None, None, None));
    }

    /// Only the fields that differ name their slots, each with the
    /// composites it is part of; equal fields name none, and a field
    /// becoming unavailable names its own.
    #[test]
    fn only_changed_fields_name_their_slots() {
        use skin_model::{TextField, TextSlots};

        use super::fields_changed;
        use crate::loading_text::ChosenChart;

        let chart = ChosenChart {
            title: Some("T".to_owned()),
            subtitle: Some("s".to_owned()),
            artist: Some("a".to_owned()),
            subartist: None,
            genre: Some("g".to_owned()),
            play_level: Some(12),
            difficulty: Some(4),
            bga: Some(true),
            length_us: Some(bms_model::TimeUs(125_400_000)),
            tempo: None,
            last_note_end: None,
            main: None,
            score: None,
        };
        assert_eq!(fields_changed(&chart, &chart.clone()), TextSlots::NONE);
        // The play level, the difficulty, the BGA flag, the length and the
        // tempos are no text: they name no slot.
        let level = ChosenChart {
            play_level: None,
            difficulty: None,
            bga: None,
            length_us: None,
            tempo: Some(bms_model::TempoMeta {
                initial: bms_model::Tempo::from_milli(150_000).unwrap(),
                min: bms_model::Tempo::from_milli(150_000).unwrap(),
                max: bms_model::Tempo::from_milli(150_000).unwrap(),
                speed: bms_model::Speed::NORMAL,
            }),
            ..chart.clone()
        };
        assert_eq!(fields_changed(&chart, &level), TextSlots::NONE);
        let artist = ChosenChart {
            artist: Some("b".to_owned()),
            ..chart.clone()
        };
        assert_eq!(
            fields_changed(&chart, &artist),
            TextSlots::field(TextField::Artist)
        );
        let gone = ChosenChart {
            subtitle: None,
            genre: None,
            ..chart.clone()
        };
        assert_eq!(
            fields_changed(&chart, &gone),
            TextSlots::field(TextField::Subtitle).with(TextSlots::field(TextField::Genre))
        );
    }

    use render::text::Fonts;
    use render::{AdapterChoice, Renderer, Target};

    use super::{LINE_STEP, MenuScreen, WindowSink, caret_area, line_top};
    use crate::render_side::Screen;
    use crate::select::{MenuInput, MenuKey, SelectScreen};

    /// A select screen whose search box has focus, holding `typed` and
    /// composing `composing`.
    fn searching(typed: &str, composing: &str) -> SelectScreen {
        let mut s = SelectScreen::new(Vec::new());
        s.input(MenuInput::Key(MenuKey::Tab));
        s.input(MenuInput::Text(typed.to_owned()));
        s.input(MenuInput::Preedit(composing.to_owned()));
        s
    }

    /// The caret's areas a screen sent.
    #[derive(Clone, Default)]
    struct Sent(Arc<Mutex<Vec<Option<[f32; 4]>>>>, Arc<AtomicBool>);

    impl WindowSink for Sent {
        fn caret(&self, area: Option<[f32; 4]>) {
            self.0.lock().unwrap().push(area);
        }

        fn presented(&self) -> Arc<AtomicBool> {
            Arc::clone(&self.1)
        }
    }

    fn warp() -> Renderer {
        Renderer::new(
            Target::Offscreen {
                width: 1920,
                height: 1080,
            },
            AdapterChoice::Warp,
        )
        .unwrap()
    }

    /// The launch screen fades in from black over 0.3 s and holds until
    /// what follows it arrives, never fading to black on its own; then it
    /// fades out over 0.3 s, begun no earlier than 1.2 s, and is over at
    /// the fade's end. A later arrival changes nothing.
    #[test]
    fn the_launch_screen_holds_until_followed_then_fades() {
        use std::time::Duration;
        let ms = Duration::from_millis;
        let waiting = super::Launch::default();
        let at = |l: super::Launch, t| l.alpha(ms(t));
        assert_eq!(at(waiting, 0), 0);
        assert_eq!(at(waiting, 150), 127);
        assert_eq!(at(waiting, 300), 255);
        assert_eq!(at(waiting, 1_500), 255);
        assert_eq!(at(waiting, 60_000), 255);
        assert!(!waiting.over(ms(60_000)));

        // Followed early: the fade out keeps the shortest time, 1.5 s.
        let mut early = super::Launch::default();
        early.followed(ms(400));
        assert_eq!(at(early, 750), 255);
        assert_eq!(at(early, 1_200), 255);
        assert_eq!(at(early, 1_350), 127);
        assert_eq!(at(early, 1_500), 0);
        assert!(!early.over(ms(1_499)));
        assert!(early.over(ms(1_500)));

        // Followed late: it held until then, and fades out from there.
        let mut late = super::Launch::default();
        late.followed(ms(5_000));
        late.followed(ms(9_000));
        assert_eq!(at(late, 5_000), 255);
        assert_eq!(at(late, 5_150), 127);
        assert_eq!(at(late, 5_300), 0);
        assert!(!late.over(ms(5_299)));
        assert!(late.over(ms(5_300)));

        // The clock's end: over at once.
        let mut end = super::Launch::default();
        end.followed(Duration::MAX);
        assert!(end.over(Duration::MAX));
    }

    /// The launch screen draws the step startup is in under the game's
    /// name, laid out again when the step changes; a screen for plays only
    /// draws black whatever the step (`tapestry play` has no launch
    /// screen's text).
    #[test]
    fn the_launch_screen_draws_its_step_line() {
        // Lit pixels in rows `rows` of the 1920-pixel-wide target.
        let lit = |screen: &MenuScreen, rows: std::ops::Range<usize>| {
            screen
                .renderer
                .read_back()
                .chunks(4 * 1920)
                .skip(rows.start)
                .take(rows.end - rows.start)
                .flat_map(|row| row.chunks(4))
                .filter(|p| p[0] > 100)
                .count()
        };
        let step = super::STEP_TOP as usize..super::STEP_TOP as usize + 60;
        let fonts = Some(Fonts::runtime().unwrap());
        let mut screen = MenuScreen::new(warp(), fonts).with_sink(Box::new(Sent::default()));
        assert!(screen.splash(255, "").is_some());
        assert_eq!(lit(&screen, step.clone()), 0);
        assert!(screen.splash(255, "選曲画面を準備しています").is_some());
        let first = lit(&screen, step.clone());
        assert!(first > 100, "{first}");
        assert!(
            screen
                .splash(255, "選曲画面を準備しています。。。。")
                .is_some()
        );
        assert!(lit(&screen, step.clone()) > first);
        // The name stays where it was.
        assert!(lit(&screen, 420..560) > 100);

        let mut screen = MenuScreen::new(warp(), None).with_sink(Box::new(Sent::default()));
        assert!(screen.splash(255, "選曲画面を準備しています").is_some());
        assert_eq!(lit(&screen, 0..1080), 0);
        assert!(screen.fonts.is_none());
    }

    /// A screen with a window to tell draws the launch screen, the game's
    /// name at the opacity of its time; one for plays only draws black, and
    /// one without a window draws no launch screen. Offscreen, where no
    /// swap chain counts a present, no frame tells the window; on a window,
    /// the splash's first frame does, black as it is.
    #[test]
    fn the_splash_tells_the_window_of_its_frame() {
        let lit = |screen: &MenuScreen| {
            screen
                .renderer
                .read_back()
                .chunks(4)
                .filter(|p| p[0] > 200)
                .count()
        };
        let sent = Sent::default();
        let fonts = Some(Fonts::runtime().unwrap());
        let mut screen = MenuScreen::new(warp(), fonts).with_sink(Box::new(sent.clone()));
        assert!(!sent.1.load(Ordering::Acquire));
        assert!(matches!(
            screen.splash(0, ""),
            Some(Ok(render::FrameOutcome::Shown))
        ));
        assert_eq!(lit(&screen), 0);
        assert!(!sent.1.load(Ordering::Acquire));
        assert!(matches!(
            screen.splash(255, ""),
            Some(Ok(render::FrameOutcome::Shown))
        ));
        assert!(lit(&screen) > 100);
        // A page after it draws the page alone.
        let page = SelectScreen::new(Vec::new()).page("");
        screen.menu(&page, true).unwrap();

        let sent = Sent::default();
        let mut screen = MenuScreen::new(warp(), None).with_sink(Box::new(sent.clone()));
        assert!(matches!(
            screen.splash(255, ""),
            Some(Ok(render::FrameOutcome::Shown))
        ));
        assert_eq!(lit(&screen), 0);
        assert!(!sent.1.load(Ordering::Acquire));
        let mut screen = MenuScreen::new(warp(), None);
        assert!(screen.splash(0, "").is_none());

        let told = crate::test_window::on_own_desktop(|| {
            let popup = crate::test_window::Popup::new(320, 180);
            let r = Renderer::new(popup.target(320, 180), AdapterChoice::Warp).unwrap();
            let sent = Sent::default();
            let mut screen = MenuScreen::new(r, None).with_sink(Box::new(sent.clone()));
            // A swap chain may skip its first frames; a few are enough.
            for _ in 0..10 {
                assert!(screen.splash(0, "").is_some());
                if sent.1.load(Ordering::Acquire) {
                    break;
                }
            }
            drop(screen);
            drop(popup);
            sent.1.load(Ordering::Acquire)
        });
        assert!(told, "the splash's frame on a window did not tell it");
    }

    /// A screen for plays only draws the skin's wait and the load's lines
    /// on the cleared canvas: it reads the font for the first page it has.
    #[test]
    fn a_screen_for_plays_only_draws_its_pages() {
        let lit = |screen: &MenuScreen| {
            screen
                .renderer
                .read_back()
                .chunks(4)
                .filter(|p| p[0] > 200 || p[1] > 200)
                .count()
        };
        let mut screen = MenuScreen::new(warp(), None);
        let wait = crate::loading_text::skin_wait_page();
        screen.menu(&wait, true).unwrap();
        assert!(lit(&screen) > 100);

        let mut screen = MenuScreen::new(warp(), None);
        screen.pending_loading(&wait, true).unwrap();
        assert!(lit(&screen) > 100);
    }

    /// A screen for plays only opens no font for what shows no page, its
    /// launch screen and its text frames: only its first page does.
    #[test]
    fn a_screen_for_plays_only_opens_no_font_without_a_page() {
        let mut screen = MenuScreen::new(warp(), None).with_sink(Box::new(Sent::default()));
        assert!(matches!(
            screen.splash(255, ""),
            Some(Ok(render::FrameOutcome::Shown))
        ));
        screen.text(&["play"]).unwrap();
        assert!(screen.fonts.is_none());
        let wait = crate::loading_text::skin_wait_page();
        screen.menu(&wait, true).unwrap();
        assert!(screen.fonts.is_some());
    }

    /// Fading the launch screen lays nothing out again: once its glyphs are
    /// in the atlas, a step allocates only inside wgpu's write of the
    /// glyphs' vertices (its staging, as every frame's sprite upload has),
    /// a few, where laying the text out would allocate per glyph; a frame
    /// at the same opacity and step, the launch screen holding while
    /// startup imports, prepares nothing, with or without a step line.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_splash_fade_lays_nothing_out_again_alloc() {
        const STEP: &str = "プレイのスキンを読み込んでいます（1/4）";
        let _warp = crate::warp_turn::take();
        let mut screen = MenuScreen::new(warp(), Some(Fonts::runtime().unwrap()));
        for step in ["", STEP] {
            screen.fade_splash(255, step).unwrap();
            screen.fade_splash(254, step).unwrap();
            let before = crate::alloc_count::this_thread();
            for _ in 0..100 {
                screen.fade_splash(254, step).unwrap();
            }
            assert_eq!(crate::alloc_count::this_thread() - before, 0, "{step}");
        }
        let mut steps = Vec::with_capacity(254);
        for alpha in (0..=253).rev() {
            let before = crate::alloc_count::this_thread();
            screen.fade_splash(alpha, STEP).unwrap();
            steps.push(crate::alloc_count::this_thread() - before);
        }
        assert!(steps.iter().all(|&n| n <= 8), "{steps:?}");
    }

    /// The search box's caret lies after the typed text and spans the
    /// composition shown there, measured on its line as laid out (here 30
    /// layout pixels a character).
    #[test]
    fn the_caret_spans_the_composition_in_the_search_line() {
        let by_chars = |s: &str| 30.0 * s.chars().count() as f32;
        let page = searching("ab", "にほ").page("");
        assert_eq!(page.lines[1].text, "検索: abにほ_");
        // "検索: ab" is 6 characters.
        assert_eq!(
            caret_area(&page, by_chars),
            Some([60.0 + 180.0, line_top(1), 60.0, LINE_STEP])
        );
        // Nothing composed: the caret, a pixel wide.
        let page = searching("ab", "").page("");
        assert_eq!(
            caret_area(&page, by_chars),
            Some([240.0, line_top(1), 1.0, LINE_STEP])
        );
        // No focus, no caret.
        let page = SelectScreen::new(Vec::new()).page("");
        assert_eq!(caret_area(&page, by_chars), None);
    }

    /// Drawing the page measures the caret in the font, sends its area to
    /// the window once per change, and underlines the composition.
    #[test]
    fn a_drawn_page_sends_its_caret_and_underlines_the_composition() {
        let sent = Sent::default();
        let mut screen = MenuScreen::new(warp(), Some(Fonts::runtime().unwrap()))
            .with_sink(Box::new(sent.clone()));
        let page = searching("ab", "にほ").page("");
        screen.menu(&page, true).unwrap();
        screen.menu(&page, true).unwrap();
        let areas = sent.0.lock().unwrap().clone();
        assert_eq!(areas.len(), 1, "{areas:?}");
        let [x, y, w, h] = areas[0].unwrap();
        // After "検索: ab", over the two kana: about a character each.
        assert!(x > 60.0 + 100.0 && x < 60.0 + 200.0, "{x}");
        assert!(w > 40.0 && w < 70.0, "{w}");
        assert_eq!((y, h), (line_top(1), LINE_STEP));

        // The underline: a white row under the composition.
        let pixels = screen.renderer.read_back();
        let row = (y + h - 5.0) as usize;
        let white = (x as usize + 1..(x + w) as usize - 1)
            .filter(|&col| {
                let i = (row * 1920 + col) * 4;
                pixels[i..i + 3].iter().all(|&c| c > 200)
            })
            .count();
        assert!(white as f32 > (w - 2.0) * 0.5, "{white} of {w}");

        // Leaving the box clears the caret.
        let page = SelectScreen::new(Vec::new()).page("");
        screen.menu(&page, true).unwrap();
        assert_eq!(sent.0.lock().unwrap().last(), Some(&None));
    }

    /// The font a screen made for plays only reads on its own thread holds
    /// every face in memory: the render thread's first shaping with it (a
    /// pending frame's line after the swap it arrives on, a strip's
    /// preparation or deferred settlement) opens and maps no file
    /// (design.md "Rendering and Skins", the result's hold).
    #[test]
    fn the_font_read_ahead_is_held_in_memory() {
        use crate::render_side::Screen;
        let mut screen = MenuScreen::new(warp(), None);
        screen.read_font_ahead();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !screen.page_font_ready() {
            assert!(!screen.font_failed, "the font's read failed");
            assert!(std::time::Instant::now() < end, "the font never read");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let fonts = screen.fonts.as_ref().expect("the font in hand");
        assert!(fonts.in_memory(), "a face of the font read from its file");
    }

    /// The font's thread not started at the hold's start is a failed read
    /// at once: the screen keeps the bitmap line and starts no thread
    /// later, even once one could be started.
    #[test]
    fn a_font_thread_not_started_is_a_failed_read() {
        use super::{FAIL_FONT_SPAWN, FONT_READS};
        use crate::render_side::Screen;
        let mut screen = MenuScreen::new(warp(), None);
        FAIL_FONT_SPAWN.store(true, Ordering::SeqCst);
        screen.read_font_ahead();
        FAIL_FONT_SPAWN.store(false, Ordering::SeqCst);
        assert!(screen.font_failed, "the spawn's failure not latched");
        let reads = FONT_READS[1].load(Ordering::SeqCst);
        for _ in 0..3 {
            assert!(!screen.page_font_ready(), "a font after the failure");
        }
        assert!(
            screen.font_ahead.is_none(),
            "a thread started after the failure"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(
            FONT_READS[1].load(Ordering::SeqCst),
            reads,
            "the font read after the failure"
        );
    }

    #[cfg(feature = "dev-tools")]
    mod skinned;
}
