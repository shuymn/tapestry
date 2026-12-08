//! The select screen's state on the game thread (design.md "Play
//! Lifecycle", "Loading and Song Selection"): the place in the library's
//! folders, or the all-chart list, or a search's results, what it lists, the
//! cursor, the search box and the order, and the page the render thread draws
//! from them ([`MenuPage`]).
//!
//! The keyboard's input comes through winit: the navigation keys move the
//! cursor, Enter and Right enter a folder or choose a chart, Escape,
//! Backspace and Left go back one place, the top-row `2` steps the order,
//! F11 and F12 step the play preset, which the game thread's flow applies,
//! Tab gives the search box focus, and text typed or committed through
//! the IME goes into the search box only while it has focus. The
//! keyboard's lane keys type nothing into the list. The controller's bound
//! lane controls come from the input thread as menu events
//! ([`menu_bindings`]) and act as the keys they stand for ([`event_key`]),
//! or, under an open option panel, as that panel's controls
//! ([`panel_control`]). Everything here runs on menus, where allocation is
//! allowed.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use audio::SystemKind;
use eval::ControlId;
use input::hid::{HidProduct, is_axis};
use input::{MenuAction, MenuBindings, MenuEvent};
use library::tables::{Table, TableError};
use library::{ChartEntry, FolderKey, FolderRow, Level, Score, Search, Sort};
use rules::RulePreset;
use skin_model::{
    ChartLabels, FolderId, MAX_VISIBLE_ROWS, Ratio, RowFeatures, RowKey, RowKind, RowScore,
    RowView, SelectedChart, SelectedInfo, SelectionLabels, SelectionPlace, SelectionView,
};

use crate::menu_screen::{Caret, LineStyle, MenuLine, MenuPage, PAGE_LINES};
use crate::ui_text::{Label, Message};

/// The most charts one search lists; a search that finds more says so.
pub const LIMIT: usize = 5_000;

pub fn table_store(root: &game::DataRoot) -> library::tables::TableStore {
    library::tables::TableStore::new(root.tables(), LIMIT, open_tables_lock)
}

fn open_tables_lock(path: &Path) -> Result<std::fs::File, TableError> {
    use std::os::windows::fs::OpenOptionsExt as _;

    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    };

    let io = |source| TableError::Io {
        path: path.to_owned(),
        source,
    };
    if game::is_link(path, crate::sound_sets_disk::link_count).map_err(io)? {
        return Err(TableError::Link(path.to_owned()));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .map_err(io)?;
    let info = crate::chart_images::file_information(&file)
        .ok_or_else(|| io(std::io::Error::last_os_error()))?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 || info.nNumberOfLinks > 1 {
        return Err(TableError::Link(path.to_owned()));
    }
    Ok(file)
}
/// The list's lines on a page: the rest are the title, the search box, the
/// notice and the keys.
const LIST_LINES: usize = PAGE_LINES - 4;
/// Lines Page Up and Page Down move.
const PAGE_STEP: usize = LIST_LINES - 2;
/// The list's line a moved cursor shows on, where the list allows.
const CURSOR_LINE: usize = LIST_LINES / 3;
/// The most notices the page joins between two looks' pages that showed
/// them: the first ones set stay, as later ones repeat or follow from
/// them, and the strip says that more came after.
pub const NOTICES: usize = 8;

/// A key the select screen acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    /// Leaves the place for its parent, as Escape does; the practice page
    /// steps a value down with it.
    Left,
    /// Acts on the row under the cursor, as Enter does; the practice page
    /// steps a value up with it.
    Right,
    /// The top-row `2`: the next order.
    Order,
    /// The previous order (the order button's negative argument).
    OrderBack,
    Enter,
    Tab,
    /// The first press of Backspace.
    Backspace,
    /// Backspace repeating while held: only the search box reads it, so a
    /// held key never climbs the folders.
    BackspaceHeld,
    Escape,
    /// P: the practice screen of the chart under the cursor.
    Practice,
    /// The controller's white key 3: practice on a chart row, as P does,
    /// and Enter on any other row.
    PracticeOrEnter,
    /// F11: the previous play preset.
    PrevPreset,
    /// F12: the next play preset.
    NextPreset,
    Digit(game::ReplaySlot),
    Replay(game::ReplaySlot),
}

/// What the window hands the select screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuInput {
    /// A key press.
    Key(MenuKey),
    /// Text typed, or committed through the IME.
    Text(String),
    /// The IME's composition so far; empty when it ends.
    Preedit(String),
    /// A controller's menu `event`, sent while `panel` was open: the key
    /// it stands for ([`event_key`]), queued with the window's keys.
    Pad {
        /// The event.
        event: MenuEvent,
        /// The panel open as its packet came.
        panel: Option<usize>,
    },
    /// A press of `button` at `at` (window pixels), observed under the
    /// pointer `word` ([`crate::pointer::PointerShared::word`]).
    Pointer {
        button: skin_model::Button,
        at: [i32; 2],
        word: u64,
    },
    /// Wheel notches, a row down each toward the user, observed under the
    /// pointer `word`.
    Wheel { notches: i32, word: u64 },
}

impl MenuInput {
    /// Whether it is the pointer's: a press or wheel notches.
    #[must_use]
    pub const fn is_pointer(&self) -> bool {
        matches!(self, Self::Pointer { .. } | Self::Wheel { .. })
    }
}

/// What a controller's bound lane control sends on the menus (design.md
/// "Input"), the one table of it: each lane key its own event, which each
/// menu reads ([`event_key`], [`panel_control`]), and the scratch scrolls:
/// an axis one line per press threshold of movement, toward higher values
/// down and lower values up (the other way round when `reversed`), and a
/// scratch of two buttons up for the first bound and down for the second,
/// a line per press and per repeat while held ([`input::MenuTap::tick`]).
fn lane_menu(lane: u8, axis: bool, nth_scratch: usize, reversed: bool) -> Option<MenuAction> {
    use input::MenuEvent::{Down, Key, Up};
    Some(match (lane, axis) {
        (0, true) => {
            let (forward, backward) = if reversed { (Up, Down) } else { (Down, Up) };
            MenuAction::Turn { forward, backward }
        }
        (0, false) if nth_scratch == 0 => MenuAction::Press(Up),
        (0, false) if nth_scratch == 1 => MenuAction::Press(Down),
        (1..=7, _) => MenuAction::Press(Key(lane)),
        _ => return None,
    })
}

/// The controller's menu controls from its key config, or `None` when no
/// controller is configured: each bound lane control as [`lane_menu`]
/// says, of the configured controller, an axis stepping every press
/// threshold of `scratch`'s movement, measured in the revolution play
/// converts it with (`scratch`'s mode and revolution when set), scrolling
/// the way `scratch`'s menu direction says.
pub fn menu_bindings(
    config: &game::KeyConfig,
    device: Option<HidProduct>,
    scratch: &game::ScratchConfig,
) -> Option<MenuBindings> {
    let product = device?;
    let mut scratch_buttons = 0;
    let controls = config
        .lanes
        .iter()
        .filter_map(|k| {
            let control = ControlId(k.control);
            let axis = is_axis(control);
            let nth = scratch_buttons;
            if k.lane == 0 && !axis {
                scratch_buttons += 1;
            }
            lane_menu(k.lane, axis, nth, scratch.menu_reversed).map(|a| (control, a))
        })
        .collect();
    Some(MenuBindings {
        product,
        controls,
        step: scratch.press_threshold,
        relative: scratch.relative,
        wrap: scratch.wrap,
    })
}

/// The select screen's key for a controller's menu event with no panel
/// open (design.md "Controller Play Loop", selection): the white keys 1
/// and 5 confirm, the white key 3 practises on a chart row and confirms on
/// any other, the white key 7 chooses the next play preset, as F12 does,
/// and the black keys go back.
pub const fn event_key(event: MenuEvent) -> MenuKey {
    match event {
        MenuEvent::Key(3) => MenuKey::PracticeOrEnter,
        MenuEvent::Key(7) => MenuKey::NextPreset,
        MenuEvent::Key(n) if n % 2 == 0 => MenuKey::Escape,
        MenuEvent::Key(_) => MenuKey::Enter,
        MenuEvent::Up => MenuKey::Up,
        MenuEvent::Down => MenuKey::Down,
    }
}

/// The option panel's control a controller's menu event is (design.md
/// "Input", option panels): its lane key, or the scratch's line.
pub const fn panel_control(event: MenuEvent) -> game::PanelControl {
    match event {
        MenuEvent::Key(n) => game::PanelControl::Key(n),
        MenuEvent::Up => game::PanelControl::Up,
        MenuEvent::Down => game::PanelControl::Down,
    }
}

/// The option panel's control window key `key` is, if any: Up and Down
/// act as the scratch's up and down steps (design.md "Input", option
/// panels).
pub const fn key_panel_control(key: MenuKey) -> Option<game::PanelControl> {
    match key {
        MenuKey::Up => Some(game::PanelControl::Up),
        MenuKey::Down => Some(game::PanelControl::Down),
        _ => None,
    }
}

/// Whether window key `key` acts on the select screen while `panel` is
/// open (design.md "Input", Menu input), as the reference's option panels
/// hold the song list (`MusicSelectInputProcessor.java` at 0.8.9): the
/// list's own input runs only with no panel open (`bar.input()`, `:290`),
/// so under any panel nothing moves the list, chooses, practises, opens
/// or leaves a folder or pages (`:115`, `:205`, `:242`); Up and Down are
/// the panel's ([`key_panel_control`]); the order key, the search box and
/// the presets act as without a panel (the order is the reference's sort
/// key, taken before the panels, `:90`; the presets are tapestry's own).
#[must_use]
pub const fn acts_under_panel(key: MenuKey, panel: Option<usize>) -> bool {
    match (panel, key) {
        (None, _) => true,
        (Some(_), MenuKey::Digit(slot)) if slot.number() == 3 => false,
        (
            Some(_),
            MenuKey::Up
            | MenuKey::Down
            | MenuKey::PageUp
            | MenuKey::PageDown
            | MenuKey::Home
            | MenuKey::End
            | MenuKey::Left
            | MenuKey::Right
            | MenuKey::Enter
            | MenuKey::Backspace
            | MenuKey::BackspaceHeld
            | MenuKey::Escape
            | MenuKey::Practice
            | MenuKey::PracticeOrEnter
            | MenuKey::Replay(_),
        ) => false,
        (
            Some(_),
            MenuKey::Order
            | MenuKey::OrderBack
            | MenuKey::Digit(_)
            | MenuKey::Tab
            | MenuKey::PrevPreset
            | MenuKey::NextPreset,
        ) => true,
    }
}

/// The result screen's command for a window key: the arrow keys switch
/// presets, and every other key does nothing there (the retry and quit
/// keys arrive as controls, which the window takes from the same press).
pub const fn result_key(key: MenuKey) -> Option<game::MenuCommand> {
    match key {
        MenuKey::Left | MenuKey::Up => Some(game::MenuCommand::PrevPreset),
        MenuKey::Right | MenuKey::Down => Some(game::MenuCommand::NextPreset),
        MenuKey::Digit(slot) => Some(game::MenuCommand::SaveSlot(slot)),
        _ => None,
    }
}

/// The result screen's command for a controller's menu event (design.md
/// "Controller Play Loop", the result): the scratch switches presets, the
/// keys 1 to 4 go back and the keys 5 and 7 retry, two blocks a hand finds
/// without looking; the key 6 steps the gauge the view's graph shows.
pub const fn result_event(event: MenuEvent) -> Option<game::MenuCommand> {
    Some(match event {
        MenuEvent::Up => game::MenuCommand::PrevPreset,
        MenuEvent::Down => game::MenuCommand::NextPreset,
        MenuEvent::Key(1..=4) => game::MenuCommand::Back,
        MenuEvent::Key(5 | 7) => game::MenuCommand::Retry,
        MenuEvent::Key(6) => game::MenuCommand::NextGauge,
        MenuEvent::Key(_) => return None,
    })
}

/// Keys the queue holds at most; a key past them is dropped and counted.
pub const QUEUED_KEYS: usize = 64;
/// Pointer entries (presses and runs of notches) the queue holds at most,
/// counted apart from the keys; one past them is refused at the window.
pub const QUEUED_POINTER: usize = 64;
/// Queue entries one pass of the game thread takes at most (design.md
/// "Input", **Pointer input**): what is pushed beyond them waits for the
/// next pass, which the push's wake schedules.
pub const MENU_PASS: usize = 128;

/// What the window hands the select screen, until the game thread takes it
/// at its next look. Nothing that carries state is ever dropped: committed
/// text joins the text before it, and an IME composition replaces the one
/// before it, so its last state, the end of a composition included, always
/// arrives. Keys are bounded ([`QUEUED_KEYS`]), and the pointer's entries
/// apart from them ([`QUEUED_POINTER`]); one past its bound is refused and
/// counted. A wheel notch joins a run of notches queued just before it.
/// The storage for both bounds is reserved once, when the queue is made,
/// and kept.
///
/// What the window publishes carries the ingress word it was observed
/// under (design.md "Play Lifecycle", the decision screen), and is
/// validated where it is taken: under the tuning step lock, an input
/// stamped with another generation, or under a closed word, is dropped
/// there. Text, compositions and notches join only those with the same
/// stamp.
#[derive(Debug)]
pub struct MenuQueue {
    inputs: Mutex<Queued>,
    dropped: AtomicU64,
    /// The keys dropped as last reported or settled
    /// ([`take_dropped`](Self::take_dropped)).
    reported: AtomicU64,
    /// Inputs observed at or before it are refused and not counted
    /// ([`refuse_until`](Self::refuse_until)); `i64::MIN`: none.
    refused_until: AtomicI64,
    /// The tuning whose ingress word validates stamped inputs; none: every
    /// input is taken.
    gate: Option<Arc<crate::tuning::LiveTuning>>,
}

impl Default for MenuQueue {
    fn default() -> Self {
        Self {
            inputs: Mutex::new(Queued {
                entries: VecDeque::with_capacity(QUEUED_KEYS + QUEUED_POINTER),
                pointers: 0,
                presses_in: 0,
                presses_out: 0,
            }),
            dropped: AtomicU64::new(0),
            reported: AtomicU64::new(0),
            refused_until: AtomicI64::new(i64::MIN),
            gate: None,
        }
    }
}

/// The queue's entries and its count of the pointer's.
#[derive(Debug)]
struct Queued {
    entries: VecDeque<(MenuInput, Option<Observed>)>,
    /// Pointer entries queued.
    pointers: usize,
    /// Presses admitted so far.
    presses_in: u64,
    /// Presses taken out so far, however (dispatched, stale or cleared).
    presses_out: u64,
}

impl Queued {
    /// Takes the front entry out, counting a pointer one.
    fn pop_front(&mut self) -> Option<(MenuInput, Option<Observed>)> {
        let entry = self.entries.pop_front()?;
        if entry.0.is_pointer() {
            self.pointers = self.pointers.saturating_sub(1);
        }
        if matches!(entry.0, MenuInput::Pointer { .. }) {
            self.presses_out = self.presses_out.wrapping_add(1);
        }
        Some(entry)
    }
}

/// What became of an input handed to the queue
/// ([`MenuQueue::push_stamped`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pushed {
    /// Queued, or joined to the one before it: the presses admitted so
    /// far.
    Queued(u64),
    /// Refused for room: past its bound.
    Full,
    /// Refused, and counted nowhere: observed by the refusal bound, while
    /// no screen owns the input or before a screen's takeover.
    Refused,
}

impl Pushed {
    /// The presses admitted so far, when it was queued.
    pub const fn queued(self) -> Option<u64> {
        match self {
            Self::Queued(n) => Some(n),
            Self::Full | Self::Refused => None,
        }
    }
}

/// How the window observed an input: the ingress word then, and when, on
/// the clock (design.md "Play Lifecycle", the decision screen).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observed {
    /// The ingress word it was observed under.
    pub stamp: input::Ingress,
    /// When it was observed.
    pub at: bms_model::TimeUs,
}

impl MenuQueue {
    /// A queue whose stamped inputs `tuning`'s ingress word validates.
    pub fn gated(tuning: Arc<crate::tuning::LiveTuning>) -> Self {
        Self {
            gate: Some(tuning),
            ..Self::default()
        }
    }

    /// Queues `input`, unstamped: the game thread's own (a development
    /// script's, a test's), always taken.
    #[cfg(any(test, feature = "dev-tools"))]
    pub fn push(&self, input: MenuInput) {
        self.push_stamped(input, None);
    }

    /// Queues `input` as it was `observed` (none: the game thread's own).
    /// Text, a composition and a wheel notch join only one observed under
    /// the same word. What became of it: queued, with the presses admitted
    /// so far, this one included; refused for room, a key past
    /// [`QUEUED_KEYS`] (counted here) or a press or a notch past
    /// [`QUEUED_POINTER`] (counted by the caller); or refused uncounted,
    /// whatever it is, when it was observed by the refusal bound
    /// ([`refuse_until`](Self::refuse_until)), before it could join one
    /// before it.
    pub fn push_stamped(&self, input: MenuInput, observed: Option<Observed>) -> Pushed {
        let stamp = observed.map(|o| o.stamp);
        let mut q = self.inputs.lock().unwrap_or_else(PoisonError::into_inner);
        if observed.is_some_and(|o| {
            let bound = self.refused_until.load(Ordering::SeqCst);
            bound != i64::MIN && o.at.0 <= bound
        }) {
            return Pushed::Refused;
        }
        let last = q
            .entries
            .back_mut()
            .filter(|(_, o)| o.map(|o| o.stamp) == stamp)
            .map(|(i, _)| i);
        match (input, last) {
            (MenuInput::Text(text), Some(MenuInput::Text(last))) => last.push_str(&text),
            (MenuInput::Preedit(text), Some(MenuInput::Preedit(last))) => *last = text,
            (
                MenuInput::Wheel { notches, word },
                Some(MenuInput::Wheel {
                    notches: last,
                    word: last_word,
                }),
            ) if word == *last_word => *last = last.saturating_add(notches),
            (key @ (MenuInput::Key(_) | MenuInput::Pad { .. }), _) => {
                let keys = q
                    .entries
                    .iter()
                    .filter(|(i, _)| matches!(i, MenuInput::Key(_) | MenuInput::Pad { .. }))
                    .count();
                if keys >= QUEUED_KEYS {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                    return Pushed::Full;
                }
                q.entries.push_back((key, observed));
            }
            (pointer @ (MenuInput::Pointer { .. } | MenuInput::Wheel { .. }), _) => {
                if q.pointers >= QUEUED_POINTER {
                    return Pushed::Full;
                }
                q.pointers += 1;
                if matches!(pointer, MenuInput::Pointer { .. }) {
                    q.presses_in = q.presses_in.wrapping_add(1);
                }
                q.entries.push_back((pointer, observed));
            }
            (input, _) => q.entries.push_back((input, observed)),
        }
        Pushed::Queued(q.presses_in)
    }

    /// Takes the oldest input whose stamp is valid now, dropping the
    /// stale ones before it.
    pub fn pop(&self) -> Option<MenuInput> {
        loop {
            if let Some((input, _)) = self.pop_observed()? {
                return Some(input);
            }
        }
    }

    /// Takes the oldest entry: none when the queue is empty, `Some(None)`
    /// when its stamp is not valid now (it is dropped), else the input and
    /// how it was observed. One entry a call, so a pass counts them.
    pub fn pop_observed(&self) -> Option<Option<(MenuInput, Option<Observed>)>> {
        let (input, observed) = self
            .inputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()?;
        let valid = match (observed, &self.gate) {
            (Some(o), Some(gate)) => gate.with_ingress(|word| word.admits(o.stamp)),
            _ => true,
        };
        Some(valid.then_some((input, observed)))
    }

    /// Whether the oldest entry is the pointer's.
    pub fn front_is_pointer(&self) -> bool {
        self.inputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .front()
            .is_some_and(|(i, _)| i.is_pointer())
    }

    /// Presses taken out of the queue so far, however.
    pub fn presses_taken(&self) -> u64 {
        self.inputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .presses_out
    }

    /// Takes every input queued, and the decision screen's presses among
    /// them observed at or after `from` (design.md "Play Lifecycle",
    /// leaving the decision screen early): Enter and a controller's white
    /// key skip, Escape and a black key cancel. One the window did not
    /// observe is never a press. The storage stays.
    pub fn take_presses(&self, from: bms_model::TimeUs) -> game::DecisionPresses {
        let mut q = self.inputs.lock().unwrap_or_else(PoisonError::into_inner);
        let mut presses = game::DecisionPresses::default();
        while let Some((i, observed)) = q.pop_front() {
            let kind = match i {
                MenuInput::Key(MenuKey::Enter) => game::DecisionCommand::Skip,
                MenuInput::Key(MenuKey::Escape) => game::DecisionCommand::Cancel,
                MenuInput::Pad { event, .. } if event.is_white() => game::DecisionCommand::Skip,
                MenuInput::Pad { event, .. } if event.is_black() => game::DecisionCommand::Cancel,
                _ => continue,
            };
            if let Some(o) = observed.filter(|o| o.at.0 >= from.0) {
                presses.note(kind, o.at);
            }
        }
        presses
    }

    /// The entries queued (tests).
    #[cfg(test)]
    pub fn queued(&self) -> usize {
        self.inputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .len()
    }

    /// The keys and controller events queued (tests).
    #[cfg(test)]
    pub fn queued_keys(&self) -> usize {
        self.inputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .iter()
            .filter(|(i, _)| matches!(i, MenuInput::Key(_) | MenuInput::Pad { .. }))
            .count()
    }

    /// The entries the queue's storage holds without growing (tests).
    #[cfg(test)]
    pub fn capacity(&self) -> usize {
        self.inputs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .capacity()
    }

    /// Keys dropped so far.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// The keys dropped since the last report or settlement, which this
    /// one is: the count the screen reading the queue reports as its own.
    pub fn take_dropped(&self) -> u64 {
        let dropped = self.dropped();
        dropped.saturating_sub(self.reported.swap(dropped, Ordering::Relaxed))
    }

    /// From now on, inputs observed at or before `at` are refused and not
    /// counted as dropped (`TimeUs(i64::MIN)`: none is, `TimeUs(i64::MAX)`:
    /// all are): the reader drops them anyway. An input's time is read
    /// before it is pushed, so one observed after a clock reading taken
    /// once this returns is judged by this bound or a later one.
    pub fn refuse_until(&self, at: bms_model::TimeUs) {
        self.refused_until.store(at.0, Ordering::SeqCst);
    }

    /// Drops the keys queued that were observed at or before `at`; the
    /// rest keep their order.
    pub fn drop_until(&self, at: bms_model::TimeUs) {
        let mut q = self.inputs.lock().unwrap_or_else(PoisonError::into_inner);
        q.entries.retain(|(i, o)| {
            !(matches!(i, MenuInput::Key(_) | MenuInput::Pad { .. })
                && o.is_some_and(|o| o.at.0 <= at.0))
        });
    }

    /// The boundary at the clock's reading `now` gives, taken under the
    /// queue's lock (selection's takeover from the launch screen, design.md
    /// "Input", Menu input): what was observed by it is refused from now on
    /// and what is queued of it dropped, keys, presses, notches and text
    /// alike, each counted out as a pop counts it; the rest keep their
    /// order. An input observed after the reading is pushed after the lock
    /// is let go, so it finds no earlier input to join and is never
    /// refused; one observed by it and pushed after is refused. The
    /// reading.
    pub fn cut(&self, now: impl FnOnce() -> bms_model::TimeUs) -> bms_model::TimeUs {
        let mut q = self.inputs.lock().unwrap_or_else(PoisonError::into_inner);
        let at = now();
        self.refused_until.store(at.0, Ordering::SeqCst);
        let Queued {
            entries,
            pointers,
            presses_out,
            ..
        } = &mut *q;
        entries.retain(|(input, observed)| {
            let gone = observed.is_some_and(|o| o.at.0 <= at.0);
            if gone && input.is_pointer() {
                *pointers = pointers.saturating_sub(1);
            }
            if gone && matches!(input, MenuInput::Pointer { .. }) {
                *presses_out = presses_out.wrapping_add(1);
            }
            !gone
        });
        at
    }

    /// The keys dropped so far are no screen's to report (design.md
    /// "Input", Menu input: they were dropped while no screen read the
    /// queue).
    pub fn settle_dropped(&self) {
        self.reported.store(self.dropped(), Ordering::Relaxed);
    }
}

/// What an input did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Acted {
    /// Nothing changed.
    Nothing,
    /// What the page shows changed.
    Changed,
    /// The place, the search or the order changed: the list is read again.
    Search,
    /// The search box gained or lost focus: the IME is allowed only while
    /// it has it.
    Focus(bool),
    /// The chart under the cursor was chosen.
    Choose(PathBuf),
    /// The chart under the cursor is to be practiced.
    Practice(PathBuf),
    Replay {
        path: PathBuf,
        sha256: [u8; 32],
        slot: game::ReplaySlot,
    },
    /// The play preset is to step: the game thread's flow, which holds
    /// the presets, takes it.
    Preset(game::PresetStep),
    LnMode,
}

/// The cue sounds selection's own sounds play, in the order a look starts
/// them.
const CUE_KINDS: [SystemKind; 6] = [
    SystemKind::Scratch,
    SystemKind::FolderOpen,
    SystemKind::FolderClose,
    SystemKind::OptionOpen,
    SystemKind::OptionClose,
    SystemKind::OptionChange,
];

/// The cue sounds selection's input asked for since the last look
/// (design.md "State Model", system sounds, Selection): a count per kind,
/// which the look after the input starts once each, and whether the visit
/// showed an option panel at the last read, which `o-open` and `o-close`
/// follow. Every input path adds here; nothing else starts a cue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectCues {
    counts: [u32; CUE_KINDS.len()],
    /// A panel showed at the last read, no panel at each entry.
    panel: bool,
}

impl SelectCues {
    /// `n` more of `kind`; a kind no cue plays is not counted.
    pub fn add(&mut self, kind: SystemKind, n: u32) {
        if let Some(i) = CUE_KINDS.iter().position(|&k| k == kind)
            && let Some(c) = self.counts.get_mut(i)
        {
            *c = c.saturating_add(n);
        }
    }

    /// The `kind`s asked for and not yet taken (tests).
    #[cfg(test)]
    #[must_use]
    pub fn count(&self, kind: SystemKind) -> u32 {
        CUE_KINDS
            .iter()
            .position(|&k| k == kind)
            .and_then(|i| self.counts.get(i))
            .copied()
            .unwrap_or(0)
    }

    /// Whether the screen shows an option panel now: `o-open` when it
    /// shows one after none, `o-close` when it shows none after one; a
    /// change between panels plays nothing.
    pub fn panel(&mut self, shown: bool) {
        if shown != std::mem::replace(&mut self.panel, shown) {
            self.add(
                if shown {
                    SystemKind::OptionOpen
                } else {
                    SystemKind::OptionClose
                },
                1,
            );
        }
    }

    /// Selection is entered: nothing asked for, and no panel shown, so a
    /// panel still held from the last visit opens anew and one released
    /// meanwhile closes nothing.
    pub fn entered(&mut self) {
        *self = Self::default();
    }

    /// Takes the counts: `start` once for each cue asked for, in
    /// [`CUE_KINDS`] order.
    pub fn take(&mut self, mut start: impl FnMut(SystemKind)) {
        for (kind, n) in CUE_KINDS.into_iter().zip(std::mem::take(&mut self.counts)) {
            for _ in 0..n {
                start(kind);
            }
        }
    }
}

/// The orders, in the order Left and Right cycle them, with their labels.
const SORTS: [(Sort, Label); 4] = [
    (Sort::Title, Label::SortTitle),
    (Sort::Artist, Label::SortArtist),
    (Sort::Level, Label::SortLevel),
    (Sort::Modified, Label::SortModified),
];

/// One line of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    /// The "all charts" row.
    All,
    /// Folder row `.0`.
    Folder(usize),
    /// The heading of the folder of chart `.0`, the first in it.
    Heading(usize),
    /// Chart `.0`.
    Chart(usize),
}

/// A selectable row's identity, which outlives the list it was read in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum RowId {
    All,
    Folder(FolderTo),
    Chart(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum FolderTo {
    Library(FolderKey),
    Table(usize),
    Level(usize, usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Folder {
    to: FolderTo,
    name: String,
    charts: u64,
}

impl From<FolderRow> for Folder {
    fn from(row: FolderRow) -> Self {
        Self {
            to: FolderTo::Library(row.key),
            name: row.name,
            charts: row.charts,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Tables {
    tables: Arc<[(Table, Vec<[u8; 16]>)]>,
    counts: Arc<HashMap<[u8; 16], u64>>,
}

impl Tables {
    fn table(&self, at: usize) -> Option<&Table> {
        self.tables.get(at).map(|(t, _)| t)
    }

    fn listed(&self, md5s: &[[u8; 16]]) -> u64 {
        md5s.iter().filter_map(|m| self.counts.get(m)).sum()
    }

    fn rows(&self) -> Vec<Folder> {
        let rows = self.tables.iter().enumerate();
        rows.map(|(at, (table, md5s))| Folder {
            to: FolderTo::Table(at),
            name: table.name.clone(),
            charts: self.listed(md5s),
        })
        .collect()
    }

    fn levels(&self, at: usize) -> Vec<Folder> {
        let Some(table) = self.table(at) else {
            return Vec::new();
        };
        let levels = table.levels.iter().enumerate();
        levels
            .map(|(level, l)| Folder {
                to: FolderTo::Level(at, level),
                name: table.label(l),
                charts: self.listed(&l.md5s),
            })
            .collect()
    }

    fn name(&self, at: usize) -> String {
        self.table(at).map_or_else(String::new, |t| t.name.clone())
    }

    fn label(&self, at: usize, level: usize) -> String {
        self.table(at)
            .and_then(|t| t.levels.get(level).map(|l| t.label(l)))
            .unwrap_or_default()
    }
}

/// A list as the cursor left it: its selectable rows in order, the cursor's
/// index among them and the line it showed on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Saved {
    order: Vec<RowId>,
    at: usize,
    line: usize,
}

impl Saved {
    /// The one rule of restoration: the first row of `order` from `at` onward
    /// that the fresh list holds, else the nearest before `at`, else the
    /// fresh list's first row. A new row is never picked by it.
    fn resolve(&self, fresh: &HashMap<RowId, usize>) -> usize {
        let find = |id: &RowId| fresh.get(id).copied();
        let after = self.order.get(self.at..).unwrap_or_default();
        let before = self.order.get(..self.at).unwrap_or_default();
        after
            .iter()
            .find_map(find)
            .or_else(|| before.iter().rev().find_map(find))
            .unwrap_or(0)
    }
}

/// A place in the library, which a query's results cover without leaving.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Place {
    /// The "all charts" row, then the one root's level or the roots' rows.
    #[default]
    Top,
    /// A folder's level. A configured root stays a level while it has rows,
    /// however it was reached; any other folder also stops being one when it
    /// becomes a song folder.
    Folder {
        key: FolderKey,
        name: String,
    },
    /// The all-chart list.
    All,
    Table(usize),
    Level(usize, usize),
}

/// Where the cursor goes when the next list arrives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Arrival {
    /// To its row by the rule, over the list it is on.
    #[default]
    Keep,
    /// To the first row: a place just entered. The place left is saved only
    /// for the return to it.
    First,
    /// To this saved list's row by the rule, at its line.
    Restore(Saved),
}

/// How the current list is read: the caller reads it from the library and
/// hands it to the method named.
#[derive(Clone, Debug)]
pub enum ListQuery<'a> {
    /// A search: [`SelectScreen::set_entries`].
    Search(Search<'a>),
    /// Top: [`SelectScreen::set_top`], of the one root's level when `one_root`
    /// and the library has rows of it, else of the rows of the roots.
    Top {
        one_root: bool,
        sort: Sort,
        counts: bool,
    },
    /// A folder's level: [`SelectScreen::set_level`].
    Level {
        key: FolderKey,
        sort: Sort,
    },
    Table,
    TableLevel {
        md5s: &'a [[u8; 16]],
        sort: Sort,
    },
}

/// The select screen.
#[derive(Clone, Debug, Default)]
pub struct SelectScreen {
    /// The place, and those it was entered from, each as the cursor left it.
    place: Place,
    stack: Vec<(Place, Saved)>,
    /// The place as it was when the query became non-empty.
    under_query: Option<Saved>,
    /// Where the cursor goes when the next list arrives.
    arrival: Arrival,
    /// Whether the list starts with the "all charts" row, and its count.
    all_row: Option<u64>,
    /// The folder rows, after it.
    folders: Vec<Folder>,
    /// The charts listed, after them; with the folder rows at most [`LIMIT`].
    entries: Vec<ChartEntry>,
    /// Whether there were more rows than [`LIMIT`].
    more: bool,
    /// The list's lines.
    rows: Vec<Row>,
    /// The selectable row under the cursor: the "all charts" row, the folder
    /// rows and the charts, in that order.
    cursor: usize,
    /// The first of `rows` the list shows.
    top: usize,
    /// The search box's text.
    query: String,
    /// The IME's composition, shown after the text.
    preedit: String,
    /// Whether the search box has focus.
    searching: bool,
    /// The order, by index into [`SORTS`].
    sort: usize,
    /// The notices the page shows (a chart's or a skin's refusal, a line the
    /// system sounds named): the ones a look's page last showed until a
    /// clear or the next one set replaces them, else the ones set since,
    /// each text once and at most [`NOTICES`], in the order they were set
    /// ([`add_notice`](Self::add_notice)).
    notices: Vec<String>,
    /// Whether a notice was dropped from `notices`, all [`NOTICES`] set:
    /// the page says so after them.
    notices_dropped: bool,
    /// Whether `notices` were set since a look's page last showed them
    /// ([`notice_shown`](Self::notice_shown)): nothing set or cleared
    /// before that page replaces them.
    unshown: bool,
    /// How many of `notices` a clear asked for before a look's page showed
    /// them: they go once it did ([`clear_notice`](Self::clear_notice)).
    clear_waiting: usize,
    /// The chosen preset's name, for the title.
    preset: String,
    /// The chosen preset file's error, or why the shelf cannot open.
    preset_error: Option<String>,
    /// Why `player.toml` could not be written, until it is.
    save_error: Option<String>,
    /// The library roots as configured: for folder names, how many, and which
    /// folders are roots, never song folders.
    roots: Vec<PathBuf>,
    /// The chosen preset, whose bests the list shows.
    bests_preset: Option<RulePreset>,
    /// Its scores, by LN mode and chart SHA-256.
    bests: HashMap<bms_model::LnMode, HashMap<[u8; 32], Score>>,
    ln_mode: bms_model::LnMode,
    /// The player's totals over every counted play, every preset's.
    totals: skin_model::PlayerTotals,
    tables: Tables,
    entering: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Arrived {
    Listed,
    Climbed,
    Unentered { path: Vec<String> },
}

impl SelectScreen {
    /// An empty screen naming folders relative to `roots`.
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Self {
            roots,
            ..Self::default()
        }
    }

    pub fn set_tables(&mut self, tables: Vec<Table>) {
        let tables = tables.into_iter().map(|t| {
            let mut seen = std::collections::HashSet::new();
            let md5s = t.levels.iter().flat_map(|l| &l.md5s);
            let md5s = md5s.filter(|m| seen.insert(**m)).copied().collect();
            (t, md5s)
        });
        self.tables.tables = tables.collect();
    }

    pub fn set_counts(&mut self, counts: HashMap<[u8; 16], u64>) {
        self.tables.counts = Arc::new(counts);
    }

    /// How the current list is read.
    pub fn list_query(&self) -> ListQuery<'_> {
        let sort = self.sort_key();
        match &self.place {
            _ if !self.query.is_empty() => ListQuery::Search(self.search()),
            Place::All => ListQuery::Search(self.search()),
            Place::Top => ListQuery::Top {
                one_root: self.roots.len() == 1,
                sort,
                counts: !self.tables.tables.is_empty(),
            },
            Place::Folder { key, .. } => ListQuery::Level {
                key: key.clone(),
                sort,
            },
            Place::Table(_) => ListQuery::Table,
            &Place::Level(at, level) => ListQuery::TableLevel {
                md5s: self
                    .tables
                    .table(at)
                    .and_then(|t| t.levels.get(level))
                    .map_or(&[], |l| &l.md5s),
                sort,
            },
        }
    }

    /// The search of the all-chart list or of a query's results: one more
    /// than [`LIMIT`], to tell when there are more.
    pub fn search(&self) -> Search<'_> {
        Search {
            text: &self.query,
            sort: self.sort_key(),
            by_folder: true,
            limit: LIMIT + 1,
        }
    }

    fn sort_key(&self) -> Sort {
        SORTS.get(self.sort).map_or(Sort::Title, |&(s, _)| s)
    }

    /// The order the list is in, by its place among those Left and Right
    /// cycle.
    pub const fn order(&self) -> usize {
        self.sort
    }

    /// The order the list is in, as a selection skin shows it.
    pub fn order_view(&self) -> skin_model::SelectionOrder {
        match self.sort_key() {
            Sort::Title => skin_model::SelectionOrder::Title,
            Sort::Artist => skin_model::SelectionOrder::Artist,
            Sort::Level => skin_model::SelectionOrder::Level,
            Sort::Modified => skin_model::SelectionOrder::Modified,
        }
    }

    /// The name of the order the list is in.
    pub fn order_label(&self) -> Label {
        SORTS
            .get(self.sort)
            .map_or(Label::SortTitle, |&(_, label)| label)
    }

    /// Whether the search box has focus.
    pub const fn searching(&self) -> bool {
        self.searching
    }

    /// The search text (dev-tools: a scenario types toward its own).
    #[cfg(feature = "dev-tools")]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The charts a search or a scan's pass found, in its order, under their
    /// folders' headings. See [`arrive`](Self::arrive) for the cursor.
    pub fn set_entries(&mut self, entries: Vec<ChartEntry>) {
        self.arrive(None, Vec::new(), entries, false, true);
    }

    /// Top's list: the "all charts" row of the library's `charts` listed, then
    /// `level`, which is the one root's or the rows of the roots.
    pub fn set_top(&mut self, level: Level, charts: u64) {
        let mut folders = self.tables.rows();
        folders.extend(level.folders.into_iter().map(Folder::from));
        self.arrive(Some(charts), folders, level.charts, level.more, false);
    }

    pub fn set_table(&mut self) -> Arrived {
        let folders = match self.place {
            Place::Table(at) => self.tables.levels(at),
            _ => Vec::new(),
        };
        if folders.is_empty()
            && let Some(path) = self.stay_out()
        {
            return Arrived::Unentered { path };
        }
        self.arrive(None, folders, Vec::new(), false, false);
        Arrived::Listed
    }

    pub fn set_table_level(&mut self, level: Level) -> Arrived {
        if level.charts.is_empty()
            && !level.more
            && let Some(path) = self.stay_out()
        {
            return Arrived::Unentered { path };
        }
        self.arrive(None, Vec::new(), level.charts, level.more, false);
        Arrived::Listed
    }

    fn stay_out(&mut self) -> Option<Vec<String>> {
        if !self.entering {
            return None;
        }
        let path = self.breadcrumb();
        self.go_back_a_place();
        Some(path)
    }

    pub fn take_entered(&mut self) -> bool {
        std::mem::take(&mut self.entering)
    }

    /// A folder's level, read for [`ListQuery::Level`]. [`Arrived::Climbed`]
    /// when that folder is no longer a level: nothing listed remains under
    /// it, or it has become a song folder, its own charts and nothing listed
    /// below them. Selection is then one place up, restored by that place's
    /// saved list, and the list is to be read again; [`Arrived::Unentered`]
    /// when the folder was just entered and lists nothing.
    pub fn set_level(&mut self, level: Level) -> Arrived {
        let navigable = match &self.place {
            Place::Folder { key, .. } => {
                let folder = key.path();
                let own = |c: &ChartEntry| c.path.parent() == Some(folder.as_path());
                // A configured root, as its path's components compare: the
                // stored key is that root's one spelling.
                let root = self.roots.contains(&folder);
                let song_folder = !root
                    && level.folders.is_empty()
                    && !level.more
                    && level.charts.iter().all(own);
                !song_folder && !(level.folders.is_empty() && level.charts.is_empty())
            }
            _ => true,
        };
        if !navigable {
            if level.folders.is_empty()
                && level.charts.is_empty()
                && let Some(path) = self.stay_out()
            {
                return Arrived::Unentered { path };
            }
            self.go_back_a_place();
            return Arrived::Climbed;
        }
        let folders = level.folders.into_iter().map(Folder::from).collect();
        self.arrive(None, folders, level.charts, level.more, false);
        Arrived::Listed
    }

    /// Puts a new list in place. The cursor goes where [`Arrival`] says, by
    /// [`Saved::resolve`] unless the place was just entered, and the list
    /// scrolls so it stays on its line where the list allows.
    fn arrive(
        &mut self,
        all_row: Option<u64>,
        mut folders: Vec<Folder>,
        mut entries: Vec<ChartEntry>,
        more: bool,
        headings: bool,
    ) {
        let saved = match std::mem::take(&mut self.arrival) {
            Arrival::Keep => Some(self.saved()),
            Arrival::First => None,
            Arrival::Restore(saved) => Some(saved),
        };
        let rows = folders.len() + entries.len();
        self.more = more || rows > LIMIT;
        folders.truncate(LIMIT);
        entries.truncate(LIMIT - folders.len());
        self.all_row = all_row;
        self.folders = folders;
        self.entries = entries;
        self.rows.clear();
        if self.all_row.is_some() {
            self.rows.push(Row::All);
        }
        self.rows.extend((0..self.folders.len()).map(Row::Folder));
        let mut folder: Option<&Path> = None;
        for (i, e) in self.entries.iter().enumerate() {
            let parent = e.path.parent();
            if headings && folder != parent {
                folder = parent;
                self.rows.push(Row::Heading(i));
            }
            self.rows.push(Row::Chart(i));
        }
        match saved {
            Some(saved) => {
                let fresh = self.row_ids().enumerate().map(|(i, id)| (id, i)).collect();
                self.cursor = saved.resolve(&fresh);
                self.scroll(saved.line);
            }
            None => {
                self.cursor = 0;
                self.scroll(CURSOR_LINE);
            }
        }
    }

    /// How many selectable rows come before the charts.
    fn lead(&self) -> usize {
        usize::from(self.all_row.is_some()) + self.folders.len()
    }

    /// The selectable rows' identities, in order.
    fn row_ids(&self) -> impl Iterator<Item = RowId> + '_ {
        self.all_row
            .iter()
            .map(|_| RowId::All)
            .chain(self.folders.iter().map(|f| RowId::Folder(f.to.clone())))
            .chain(self.entries.iter().map(|e| RowId::Chart(e.path.clone())))
    }

    /// The list as the cursor leaves it.
    fn saved(&self) -> Saved {
        Saved {
            order: self.row_ids().collect(),
            at: self.cursor,
            line: self.cursor_line().unwrap_or(CURSOR_LINE),
        }
    }

    /// Goes one place up, restored by that place's saved list: `false` at Top.
    fn go_back_a_place(&mut self) -> bool {
        let Some((place, saved)) = self.stack.pop() else {
            return false;
        };
        self.place = place;
        self.arrival = Arrival::Restore(saved);
        self.entering = false;
        true
    }

    /// Enters `place` from the current one, the cursor on its first row.
    fn enter(&mut self, place: Place) -> Acted {
        let left = std::mem::replace(&mut self.place, place);
        self.stack.push((left, self.saved()));
        self.arrival = Arrival::First;
        self.entering = true;
        Acted::Search
    }

    /// Opens on the all-chart list, as "all charts" entered from Top does
    /// (dev-tools scripts and the tests that run in that list).
    #[cfg(any(test, feature = "dev-tools"))]
    pub fn show_all(&mut self) {
        self.place = Place::All;
        self.stack.clear();
        self.stack.push((
            Place::Top,
            Saved {
                order: vec![RowId::All],
                ..Saved::default()
            },
        ));
        self.arrival = Arrival::First;
    }

    /// Puts the cursor on the chart at `path`; `false` when it is not
    /// listed. The list stays as it is when the chart is already under the
    /// cursor.
    pub fn select_path(&mut self, path: &Path) -> bool {
        match self.entries.iter().position(|e| e.path == path) {
            Some(i) => {
                let at = self.lead() + i;
                if at != self.cursor {
                    self.cursor = at;
                    self.scroll(CURSOR_LINE);
                }
                true
            }
            None => false,
        }
    }

    /// The list's row of the selectable row under the cursor; none while
    /// nothing is listed.
    fn cursor_row(&self) -> Option<usize> {
        let row = self.row_at_cursor()?;
        self.rows.iter().position(|r| *r == row)
    }

    /// The selectable row under the cursor; none while nothing is listed.
    fn row_at_cursor(&self) -> Option<Row> {
        self.row_of(self.cursor)
    }

    /// The line of the list the cursor shows on; none while nothing is
    /// listed.
    pub fn cursor_line(&self) -> Option<usize> {
        self.cursor_row().map(|at| at.saturating_sub(self.top))
    }

    /// Scrolls the list so the cursor shows on its `line`, or as near it
    /// as the list allows: the list neither starts above its first row
    /// nor ends short of a page while it has more rows.
    fn scroll(&mut self, line: usize) {
        let at = self.cursor_row().unwrap_or(0);
        let last = self.rows.len().saturating_sub(LIST_LINES);
        self.top = at.saturating_sub(line).min(last);
    }

    /// The chart under the cursor; none on another row.
    pub fn selected(&self) -> Option<&ChartEntry> {
        self.cursor
            .checked_sub(self.lead())
            .and_then(|i| self.entries.get(i))
    }

    /// How many charts are under the current place: its folder rows' counts
    /// and its chart rows.
    pub fn listed(&self) -> usize {
        let below: u64 = self.folders.iter().map(|f| f.charts).sum();
        usize::try_from(below).unwrap_or(usize::MAX) + self.entries.len()
    }

    /// The selectable row under the cursor: the all-chart row, the folders
    /// and the charts count together, in that order.
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// The selectable rows listed.
    pub fn selectable(&self) -> usize {
        self.lead() + self.entries.len()
    }

    /// The kind of the selectable row at `index`; none past the list.
    pub fn row_kind_at(&self, index: usize) -> Option<skin_model::RowRefKind> {
        let all = usize::from(self.all_row.is_some());
        if index < all {
            Some(skin_model::RowRefKind::All)
        } else if index < self.lead() {
            Some(skin_model::RowRefKind::Folder)
        } else {
            (index < self.selectable()).then_some(skin_model::RowRefKind::Chart)
        }
    }

    /// Moves the cursor to the selectable row at `index`, as a key's move
    /// does; whether it moved.
    pub fn move_to(&mut self, index: usize) -> bool {
        if index >= self.selectable() || index == self.cursor {
            return false;
        }
        self.cursor = index;
        self.scroll(CURSOR_LINE);
        true
    }

    /// Whether the IME composes in the search box: its keys, and the
    /// pointer, do nothing meanwhile.
    pub fn composing(&self) -> bool {
        !self.preedit.is_empty()
    }

    /// The selectable index of a listed row; none for a heading.
    fn selectable_index(&self, row: Row) -> Option<u32> {
        let all = usize::from(self.all_row.is_some());
        let index = match row {
            Row::All => 0,
            Row::Folder(i) => all + i,
            Row::Chart(i) => self.lead() + i,
            Row::Heading(_) => return None,
        };
        u32::try_from(index).ok()
    }

    /// The selectable row of chart `i` of [`entries`](Self::entries)
    /// (dev-tools scripts).
    #[cfg(feature = "dev-tools")]
    pub fn chart_row(&self, i: usize) -> usize {
        self.lead() + i
    }

    /// The selectable row of the folder row of this name (dev-tools scripts).
    #[cfg(feature = "dev-tools")]
    pub fn folder_row(&self, name: &str) -> Option<usize> {
        let at = self.folders.iter().position(|f| f.name == name)?;
        Some(usize::from(self.all_row.is_some()) + at)
    }

    /// What the row under the cursor names (dev-tools scripts): `all`, a
    /// folder's name or a chart's file name.
    #[cfg(feature = "dev-tools")]
    pub fn cursor_name(&self) -> Option<String> {
        Some(match self.row_at_cursor()? {
            Row::All => "all".to_owned(),
            Row::Folder(i) => self.folders.get(i)?.name.clone(),
            Row::Chart(i) | Row::Heading(i) => {
                let path = &self.entries.get(i)?.path;
                path.file_name()?.to_string_lossy().into_owned()
            }
        })
    }

    /// The charts listed, in order (dev-tools scripts).
    #[cfg(feature = "dev-tools")]
    pub fn entries(&self) -> &[ChartEntry] {
        &self.entries
    }

    /// Forgets an IME composition left from before a chart: its end may
    /// have arrived while the chart played, with what it typed.
    pub fn end_composition(&mut self) {
        self.preedit.clear();
    }

    /// Shows `notice` as one a look's page showed, or nothing.
    #[cfg(test)]
    pub fn set_notice(&mut self, notice: Option<String>) {
        self.notices = notice.into_iter().collect();
        self.notices_dropped = false;
        self.unshown = false;
        self.clear_waiting = 0;
    }

    /// A page of a look that chose nothing carries the notices: from now
    /// on the next notice replaces them, and a clear removes them; the
    /// ones a clear asked for before go now. Whether any went.
    pub fn notice_shown(&mut self) -> bool {
        self.unshown = false;
        let asked = std::mem::take(&mut self.clear_waiting);
        if asked == 0 {
            return false;
        }
        self.notices.drain(..asked.min(self.notices.len()));
        if self.notices.is_empty() {
            self.notices_dropped = false;
        }
        true
    }

    /// Shows `notice` after the ones set since a look's page last showed
    /// them, joined with " / " in the order they were set, unless it is
    /// one of them (one a clear asked for moves here, out of the clear);
    /// after [`NOTICES`] it is dropped, and the page says so. Ones that
    /// page showed are replaced. Whether they were (or nothing showed).
    pub fn add_notice(&mut self, notice: String) -> bool {
        let replaced = !self.unshown;
        if replaced {
            self.notices.clear();
            self.notices_dropped = false;
        }
        match self.notices.iter().position(|n| *n == notice) {
            Some(at) if at < self.clear_waiting => {
                self.notices.remove(at);
                self.clear_waiting = self.clear_waiting.saturating_sub(1);
                self.notices.push(notice);
            }
            Some(_) => {}
            None if self.notices.len() < NOTICES => self.notices.push(notice),
            None => self.notices_dropped = true,
        }
        self.unshown = true;
        replaced
    }

    /// Clears the notices a look's page showed; ones set since stay for
    /// the next such page, and go after it ([`notice_shown`]).
    ///
    /// [`notice_shown`]: Self::notice_shown
    pub fn clear_notice(&mut self) {
        if self.unshown {
            self.clear_waiting = self.notices.len();
        } else {
            self.notices.clear();
            self.notices_dropped = false;
        }
    }

    /// Whether a clear waits for a look's page to show the notices it
    /// clears ([`clear_notice`](Self::clear_notice)).
    pub const fn clear_waits(&self) -> bool {
        self.clear_waiting > 0
    }

    /// The notices the page shows, joined.
    fn notice(&self) -> Option<String> {
        if self.notices.is_empty() {
            return None;
        }
        let mut text = self.notices.join(" / ");
        if self.notices_dropped {
            text.push_str(" / …");
        }
        Some(text)
    }

    /// Shows the chosen preset in the title and, while no refusal shows,
    /// the error of its file, or why the shelf cannot open.
    pub fn set_preset(&mut self, name: String, error: Option<String>) {
        self.preset = name;
        self.preset_error = error;
    }

    /// The chosen preset's name, as the title shows it.
    pub fn preset(&self) -> &str {
        &self.preset
    }

    /// Shows why `player.toml` could not be written, while no refusal
    /// shows; `None` once it was.
    pub fn set_save_error(&mut self, error: Option<String>) {
        self.save_error = error;
    }

    /// The preset whose bests the list shows; `None` shows none. Another
    /// preset drops the scores read under the one before, which
    /// [`set_bests`](Self::set_bests) replaces with its own.
    pub fn set_bests_preset(&mut self, preset: Option<RulePreset>) {
        if preset != self.bests_preset {
            self.bests.clear();
        }
        self.bests_preset = preset;
    }

    /// The preset whose bests the list shows.
    pub const fn bests_preset(&self) -> Option<&RulePreset> {
        self.bests_preset.as_ref()
    }

    /// The scores of [`bests_preset`](Self::bests_preset), by chart.
    pub fn set_bests(&mut self, ln_mode: bms_model::LnMode, bests: HashMap<[u8; 32], Score>) {
        self.bests.insert(ln_mode, bests);
    }

    pub const fn set_ln_mode(&mut self, ln_mode: bms_model::LnMode) {
        self.ln_mode = ln_mode;
    }

    /// The player's totals the view shows on every row.
    pub const fn set_totals(&mut self, totals: skin_model::PlayerTotals) {
        self.totals = totals;
    }

    /// Acts on one input, its cue sounds dropped (tests).
    #[cfg(test)]
    pub fn input(&mut self, input: MenuInput) -> Acted {
        self.input_cued(input, &mut SelectCues::default())
    }

    /// Acts on one input, adding the cue sounds it asks for to `cues`: one
    /// `scratch` for a key that moves the cursor (a one-row step moves one
    /// row, and a jump, which the source has no key for, sounds once
    /// however far it goes), `f-close` for a place left for its parent
    /// (none when Back clears a query, which leaves no place, or finds
    /// Top), and `o-change` for an order step.
    pub fn input_cued(&mut self, input: MenuInput, cues: &mut SelectCues) -> Acted {
        if let MenuInput::Pad { event, .. } = input {
            return self.input_cued(MenuInput::Key(event_key(event)), cues);
        }
        if self.searching {
            return self.search_input(input);
        }
        let MenuInput::Key(key) = input else {
            // Typing goes to the search box only while it has focus: the
            // lane keys type letters.
            return Acted::Nothing;
        };
        let last = self.selectable().saturating_sub(1);
        // A ring step or a page step: none with nothing listed.
        let step = |forward, steps| self.ring_to(forward, steps).map(|to| (to, true));
        let page = |forward| self.page_to(forward).map(|to| (to, true));
        let key = match key {
            MenuKey::Digit(slot) if slot.number() == 2 => MenuKey::Order,
            k => k,
        };
        let to = match key {
            MenuKey::Digit(slot) if slot.number() == 3 => return Acted::LnMode,
            MenuKey::Digit(_) => return Acted::Nothing,
            MenuKey::Replay(slot) => return self.replay_on_row(slot),
            MenuKey::Up => step(false, 1),
            MenuKey::Down => step(true, 1),
            MenuKey::PageUp => page(false),
            MenuKey::PageDown => page(true),
            MenuKey::Home => Some((0, false)),
            MenuKey::End => Some((last, false)),
            MenuKey::Order | MenuKey::OrderBack => {
                let n = SORTS.len();
                self.sort = if key == MenuKey::Order {
                    (self.sort + 1) % n
                } else {
                    (self.sort + n - 1) % n
                };
                // Source: SF-012
                cues.add(SystemKind::OptionChange, 1);
                return Acted::Search;
            }
            MenuKey::Tab => {
                self.searching = true;
                return Acted::Focus(true);
            }
            MenuKey::Enter | MenuKey::Right | MenuKey::Practice | MenuKey::PracticeOrEnter => {
                return self.act_on_row(key);
            }
            MenuKey::PrevPreset => return Acted::Preset(game::PresetStep::Prev),
            MenuKey::NextPreset => return Acted::Preset(game::PresetStep::Next),
            MenuKey::Backspace | MenuKey::Escape | MenuKey::Left => {
                let left = self.stack.len();
                let acted = self.back();
                if self.stack.len() < left {
                    // Source: SF-012
                    cues.add(SystemKind::FolderClose, 1);
                }
                return acted;
            }
            MenuKey::BackspaceHeld => return Acted::Nothing,
        };
        let Some((to, ring)) = to else {
            return Acted::Nothing;
        };
        // A ring step sounds as it is asked for, even back onto its own
        // row; Home and End only when they move.
        // Source: SF-012
        // Source: SF-016
        if ring || to != self.cursor {
            cues.add(SystemKind::Scratch, 1);
        }
        if to == self.cursor {
            return Acted::Nothing;
        }
        self.cursor = to;
        self.scroll(CURSOR_LINE);
        Acted::Changed
    }

    /// The charts within `reach` selectable rows of the cursor around the
    /// list's ring, as the cursor moves, nearest first (+1, −1, +2, −2,
    /// …), each row once and never the cursor's own; the all-charts row
    /// and folder rows are passed over (design.md "Rendering and Skins",
    /// chart images: the fill).
    pub fn charts_near(&self, reach: usize) -> Vec<&ChartEntry> {
        let n = self.selectable();
        let mut near = Vec::new();
        if n == 0 {
            return near;
        }
        let at = self.cursor % n;
        let chart = |index: usize| {
            index
                .checked_sub(self.lead())
                .and_then(|i| self.entries.get(i))
        };
        // Past half the ring a distance reaches rows a nearer one did.
        for d in 1..=reach.min(n / 2) {
            near.extend(chart((at + d) % n));
            if 2 * d != n {
                near.extend(chart((at + n - d) % n));
            }
        }
        near
    }

    /// The selectable row `steps` rows forward (or back) of the cursor
    /// around the list's ring; none while nothing is listed.
    // Source: SF-016
    pub fn ring_to(&self, forward: bool, steps: usize) -> Option<usize> {
        let n = self.selectable();
        if n == 0 {
            return None;
        }
        let at = self.cursor % n;
        let steps = steps % n;
        Some(if forward {
            (at + steps) % n
        } else {
            (at + n - steps) % n
        })
    }

    /// The row a page step lands on: [`PAGE_STEP`] rows forward (or
    /// back) of the cursor, stopping at the list's last (or first) row;
    /// from that end row, the other end. None while nothing is listed.
    pub fn page_to(&self, forward: bool) -> Option<usize> {
        let last = self.selectable().checked_sub(1)?;
        let at = self.cursor.min(last);
        Some(match (forward, at) {
            (true, a) if a == last => 0,
            (true, a) => a.saturating_add(PAGE_STEP).min(last),
            (false, 0) => last,
            (false, a) => a.saturating_sub(PAGE_STEP),
        })
    }

    /// The selectable row at `index`; none past the list.
    fn row_of(&self, index: usize) -> Option<Row> {
        let all = usize::from(self.all_row.is_some());
        if index < all {
            Some(Row::All)
        } else if index < self.lead() {
            Some(Row::Folder(index - all))
        } else {
            let i = index - self.lead();
            (i < self.entries.len()).then_some(Row::Chart(i))
        }
    }

    /// The line saying the list is cut at [`LIMIT`] rows, while it is.
    pub fn cut_line(&self) -> Option<String> {
        self.more.then(|| Message::ListCut { limit: LIMIT }.text())
    }

    /// Enter (or Right), P, or the controller's white key 3 on the row
    /// under the cursor: a chart is chosen, or practiced with P and the
    /// white key 3; every key but P enters a folder or the all-chart list.
    fn act_on_row(&mut self, key: MenuKey) -> Acted {
        let practice = matches!(key, MenuKey::Practice | MenuKey::PracticeOrEnter);
        let enters = key != MenuKey::Practice;
        match self.row_at_cursor() {
            Some(Row::Chart(i)) => {
                let Some(path) = self.entries.get(i).map(|e| e.path.clone()) else {
                    return Acted::Nothing;
                };
                self.clear_notice();
                if practice {
                    Acted::Practice(path)
                } else {
                    Acted::Choose(path)
                }
            }
            Some(Row::All) if enters => self.enter(Place::All),
            Some(Row::Folder(i)) if enters => {
                let Some(row) = self.folders.get(i) else {
                    return Acted::Nothing;
                };
                let place = match &row.to {
                    FolderTo::Library(key) => Place::Folder {
                        key: key.clone(),
                        name: row.name.clone(),
                    },
                    &FolderTo::Table(at) => Place::Table(at),
                    &FolderTo::Level(at, level) => Place::Level(at, level),
                };
                self.enter(place)
            }
            _ => Acted::Nothing,
        }
    }

    fn replay_on_row(&mut self, slot: game::ReplaySlot) -> Acted {
        let Some(Row::Chart(i)) = self.row_at_cursor() else {
            return Acted::Nothing;
        };
        let Some(e) = self.entries.get(i) else {
            return Acted::Nothing;
        };
        let (path, sha256) = (e.path.clone(), e.sha256);
        self.clear_notice();
        Acted::Replay { path, sha256, slot }
    }

    /// Back, outside the search box: results clear their query, a place
    /// returns to the one it was entered from, and Top stays.
    fn back(&mut self) -> Acted {
        if !self.query.is_empty() {
            self.query.clear();
            self.return_from_query();
            return Acted::Search;
        }
        if self.go_back_a_place() {
            Acted::Search
        } else {
            Acted::Nothing
        }
    }

    /// The query is empty: the place returns as it was saved.
    fn return_from_query(&mut self) {
        if let Some(saved) = self.under_query.take() {
            self.arrival = Arrival::Restore(saved);
        }
    }

    fn search_input(&mut self, input: MenuInput) -> Acted {
        match input {
            MenuInput::Text(text) => {
                if self.query.is_empty() && !text.is_empty() {
                    // A query retyped before the emptied one's list was read
                    // keeps the place saved then.
                    self.under_query = Some(match std::mem::take(&mut self.arrival) {
                        Arrival::Restore(saved) => saved,
                        Arrival::Keep | Arrival::First => self.saved(),
                    });
                }
                self.query.push_str(&text);
                Acted::Search
            }
            MenuInput::Preedit(text) => {
                self.preedit = text;
                Acted::Changed
            }
            // While the IME composes, its keys are its own.
            MenuInput::Key(_) if !self.preedit.is_empty() => Acted::Nothing,
            MenuInput::Key(MenuKey::Backspace | MenuKey::BackspaceHeld) => {
                if self.query.pop().is_some() {
                    if self.query.is_empty() {
                        self.return_from_query();
                    }
                    Acted::Search
                } else {
                    Acted::Nothing
                }
            }
            MenuInput::Key(MenuKey::Enter | MenuKey::Tab | MenuKey::Escape) => {
                self.searching = false;
                Acted::Focus(false)
            }
            // A controller's event came as its key ([`Self::input`]); the
            // pointer acts through the game thread's dispatch, never here.
            MenuInput::Key(_)
            | MenuInput::Pad { .. }
            | MenuInput::Pointer { .. }
            | MenuInput::Wheel { .. } => Acted::Nothing,
        }
    }

    /// The page as it stands, with `status` (the library's state) in the
    /// title.
    pub fn page(&self, status: &str) -> MenuPage {
        let line = |text: String, style| MenuLine { text, style };
        let sort = SORTS
            .get(self.sort)
            .map_or(Label::SortTitle, |&(_, label)| label);
        let name = self.breadcrumb().pop().unwrap_or_default();
        let place = if self.query.is_empty() {
            match &self.place {
                Place::Top => None,
                Place::Folder { .. } | Place::Table(_) | Place::Level(..) => Some(name.as_str()),
                Place::All => Some(Label::AllCharts.text()),
            }
        } else {
            Some(Label::SearchResults.text())
        };
        let title = Message::SelectTitle {
            place,
            listed: self.listed(),
            more: self.more,
            sort,
            preset: &self.preset,
            status,
        };
        let mut lines = vec![line(title.text(), LineStyle::Title)];
        let mut caret = None;
        lines.push(if self.searching {
            let text = Message::SearchEditing { query: &self.query }.text();
            let start = text.len();
            caret = Some(Caret {
                line: lines.len(),
                start,
                end: start + self.preedit.len(),
            });
            line(format!("{text}{}_", self.preedit), LineStyle::Search)
        } else {
            line(
                Message::SearchIdle { query: &self.query }.text(),
                LineStyle::Search,
            )
        });
        lines.push(line(
            self.notice()
                .or_else(|| self.save_error.clone())
                .or_else(|| self.preset_error.clone())
                .unwrap_or_default(),
            LineStyle::Notice,
        ));
        // The list's page of rows, from the cursor's line to the page's end.
        let view = self
            .cursor_line()
            .map_or_else(SelectionView::default, |at| {
                self.view(at, LIST_LINES.saturating_sub(at + 1), true)
            });
        for (i, row) in view.rows.iter().enumerate() {
            let style = |other| {
                if Some(i) == view.cursor {
                    LineStyle::Cursor
                } else {
                    other
                }
            };
            lines.push(match row.kind {
                RowKind::All { charts } => line(
                    Message::AllChartsRow {
                        charts: charts.into(),
                    }
                    .text(),
                    style(LineStyle::Folder),
                ),
                RowKind::Folder { charts } => line(
                    format!("  ▶ {}  ({charts})", row.title),
                    style(LineStyle::Folder),
                ),
                RowKind::Heading => line(format!("▼ {}", row.title), LineStyle::Folder),
                RowKind::Chart => line(self.chart_line(row), style(LineStyle::Chart)),
            });
        }
        if self.entries.is_empty() && self.folders.is_empty() {
            lines.push(line(
                if self.query.is_empty() {
                    Label::NoCharts
                } else {
                    Label::NotFound
                }
                .text()
                .to_owned(),
                LineStyle::Chart,
            ));
        }
        while lines.len() < PAGE_LINES - 1 {
            lines.push(line(String::new(), LineStyle::Chart));
        }
        lines.push(line(Label::SelectHelp.text().to_owned(), LineStyle::Help));
        MenuPage { lines, caret }
    }

    /// The snapshot of the list: the cursor's row with up to `before` rows
    /// above it and `after` below it that the list has, at most
    /// [`MAX_VISIBLE_ROWS`] together, and what is known of the place, the
    /// query and the chart under the cursor. Without `headings` the list's
    /// heading rows are left out, so `before` and `after` count selectable
    /// rows only: a skin's song list shows no headings, which group the
    /// built-in page's lines. A skin's window also runs around the list's
    /// ring: it has exactly `before + 1 + after` rows (capped), the row
    /// above the first being the last, so a list shorter than the window
    /// repeats; with nothing listed it has none. The built-in page's
    /// window stops at the list's ends.
    pub fn view(&self, before: usize, after: usize, headings: bool) -> SelectionView {
        let (rows, cursor) = if headings {
            self.page_window(before, after)
        } else {
            self.ring_window(before, after)
        };
        let selectable = self.lead() + self.entries.len();
        let position = (selectable > 1)
            .then(|| Ratio::new(self.cursor as u64, selectable as u64 - 1))
            .flatten();
        let place = match &self.place {
            _ if !self.query.is_empty() => SelectionPlace::Results,
            Place::Top => SelectionPlace::Top,
            Place::Folder { .. } | Place::Table(_) | Place::Level(..) => {
                SelectionPlace::Folder(self.breadcrumb())
            }
            Place::All => SelectionPlace::All,
        };
        SelectionView {
            rows,
            cursor,
            position,
            place,
            query: self.query.clone(),
            selected: self.selected().map(|e| self.selected_chart(e)),
            list_revision: 0,
            totals: self.totals,
            ln_mode: self.ln_mode,
        }
    }

    /// The built-in page's window: the cursor's line with up to `before`
    /// lines above it and `after` below that the list has, headings
    /// included, and the cursor's place in it.
    fn page_window(&self, before: usize, after: usize) -> (Vec<RowView>, Option<usize>) {
        let at = self
            .row_at_cursor()
            .and_then(|row| self.rows.iter().position(|r| *r == row));
        let (start, end) = at.map_or((0, 0), |at| {
            let before = before.min(MAX_VISIBLE_ROWS - 1).min(at);
            let after = after.min(MAX_VISIBLE_ROWS - 1 - before);
            (at - before, at + after + 1)
        });
        let rows = self
            .rows
            .iter()
            .skip(start)
            .take(end - start)
            // The built-in page's lines name no selectable row.
            .map(|&row| RowView {
                index: None,
                ..self.row_view(row)
            })
            .collect();
        (rows, at.map(|at| at - start))
    }

    /// A skin's window: `before` rows above the cursor and `after` below,
    /// capped together at [`MAX_VISIBLE_ROWS`], taken around the list's
    /// ring of selectable rows, each with its selectable index; none and
    /// no cursor while nothing is listed.
    // Source: SF-016
    fn ring_window(&self, before: usize, after: usize) -> (Vec<RowView>, Option<usize>) {
        let n = self.selectable();
        if n == 0 || self.row_at_cursor().is_none() {
            return (Vec::new(), None);
        }
        let before = before.min(MAX_VISIBLE_ROWS - 1);
        let after = after.min(MAX_VISIBLE_ROWS - 1 - before);
        let start = (self.cursor % n + n - before % n) % n;
        let rows = (0..=before + after)
            .filter_map(|k| self.row_of((start + k) % n))
            .map(|row| RowView {
                index: self.selectable_index(row),
                ..self.row_view(row)
            })
            .collect();
        (rows, Some(before))
    }

    /// The names of the folders entered from Top's level to the current
    /// place, outermost first: with several roots, the root's row first.
    fn breadcrumb(&self) -> Vec<String> {
        self.stack
            .iter()
            .map(|(place, _)| place)
            .chain(std::iter::once(&self.place))
            .filter_map(|place| match place {
                Place::Folder { name, .. } => Some(name.clone()),
                &Place::Table(at) => Some(self.tables.name(at)),
                &Place::Level(at, level) => Some(self.tables.label(at, level)),
                Place::Top | Place::All => None,
            })
            .collect()
    }

    /// A row of the list as the snapshot shows it.
    fn row_view(&self, row: Row) -> RowView {
        let count = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
        let blank = |key, kind, title| RowView {
            key,
            kind,
            index: None,
            title,
            subtitle: String::new(),
            artist: String::new(),
            level: String::new(),
            level_value: 0,
            difficulty: None,
            score: RowScore::Unplayed,
            features: None,
            random: false,
        };
        match row {
            Row::All => blank(
                RowKey::All,
                RowKind::All {
                    charts: count(self.all_row.unwrap_or(0)),
                },
                String::new(),
            ),
            Row::Folder(i) => self.folders.get(i).map_or_else(
                || blank(RowKey::All, RowKind::Heading, String::new()),
                |f| {
                    let key = match &f.to {
                        FolderTo::Library(key) => RowKey::Folder(FolderId::new(key.path())),
                        &FolderTo::Table(at) => RowKey::Table {
                            table: self.tables.name(at),
                            level: None,
                        },
                        &FolderTo::Level(at, _) => RowKey::Table {
                            table: self.tables.name(at),
                            level: Some(f.name.clone()),
                        },
                    };
                    blank(
                        key,
                        RowKind::Folder {
                            charts: count(f.charts),
                        },
                        f.name.clone(),
                    )
                },
            ),
            Row::Heading(i) => {
                let folder = self
                    .entries
                    .get(i)
                    .and_then(|e| e.path.parent())
                    .unwrap_or(Path::new(""));
                blank(
                    RowKey::Heading(FolderId::new(folder.to_owned())),
                    RowKind::Heading,
                    self.folder_name(folder),
                )
            }
            Row::Chart(i) => self.entries.get(i).map_or_else(
                || blank(RowKey::All, RowKind::Heading, String::new()),
                |e| {
                    let h = &e.header;
                    let text = |f: &Option<String>| f.clone().unwrap_or_default();
                    RowView {
                        key: RowKey::Chart(e.path.clone()),
                        kind: RowKind::Chart,
                        index: None,
                        title: text(&h.title),
                        subtitle: text(&h.subtitle),
                        artist: text(&h.artist),
                        level: text(&h.playlevel),
                        level_value: level_value(h.playlevel.as_deref()),
                        difficulty: difficulty(e),
                        score: self.score_of(e),
                        features: e
                            .summary
                            .as_ref()
                            .map(|s| RowFeatures::of(s, e.ln_mode_in_effect(self.ln_mode))),
                        random: e.random,
                    }
                },
            ),
        }
    }

    /// The chart's score under the chosen preset; unplayed without one.
    fn score_of(&self, e: &ChartEntry) -> RowScore {
        self.bests_preset.as_ref().map_or(RowScore::Unplayed, |p| {
            crate::bests::row_score(self.mode_best(e), p)
        })
    }

    /// What is known of the chart under the cursor.
    fn selected_chart(&self, e: &ChartEntry) -> SelectedChart {
        let h = &e.header;
        let stored = self.stored(e);
        let text = |f: &Option<String>| f.clone().unwrap_or_default();
        SelectedChart {
            labels: ChartLabels {
                title: text(&h.title),
                subtitle: text(&h.subtitle),
                artist: text(&h.artist),
                subartist: text(&h.subartist),
                genre: text(&h.genre),
                level: text(&h.playlevel),
                level_value: level_value(h.playlevel.as_deref()),
                difficulty: difficulty(e),
            },
            summary: e.summary,
            random: e.random,
            max_ex: max_ex(e, self.bests_preset.as_ref(), self.ln_mode),
            score: self.score_of(e),
            bga: e.bga,
            text: e.facts.is_some_and(|f| f.text),
            stop: e.facts.is_some_and(|f| f.stop),
            replays: [false; 4],
            // The stored rank (the seed-0 parse's) classed by the rule
            // play and result class their parse's rank with (design.md
            // "Rendering and Skins", chart metadata).
            judge_class: e
                .rank
                .and_then(skin_beatoraja::JudgeClass::of_rank)
                .map(skin_beatoraja::JudgeClass::index),
            clears: stored.map_or(0, |s| s.clears),
            best: stored
                .and_then(|s| s.best.as_ref())
                .map(crate::bests::selected_best),
            info: e.info.map(selected_info),
            graphs: None,
        }
    }

    /// The chart's stored score under the chosen preset; none without one.
    fn stored(&self, e: &ChartEntry) -> Option<&Score> {
        self.bests_preset.as_ref()?;
        self.mode_best(e)
    }

    fn mode_best(&self, e: &ChartEntry) -> Option<&Score> {
        self.bests
            .get(&e.ln_mode_in_effect(self.ln_mode))?
            .get(&e.sha256)
    }

    /// A heading's text: its folder under its root.
    fn folder_name(&self, folder: &Path) -> String {
        let under = self
            .roots
            .iter()
            .find_map(|r| folder.strip_prefix(r).ok())
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(folder);
        under.display().to_string()
    }

    /// A chart row's line: its lamp and best EX under the chosen preset
    /// ([`crate::bests::chart_cell`]), level, title, subtitle and artist, or
    /// its file name when it has no title.
    fn chart_line(&self, row: &RowView) -> String {
        let title = match &row.key {
            RowKey::Chart(path) if row.title.is_empty() => path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
            _ => row.title.clone(),
        };
        let cell = crate::bests::chart_cell(&row.score, self.bests_preset.as_ref());
        let level = if row.level.is_empty() {
            "-"
        } else {
            &row.level
        };
        let mut text = format!("    {cell} ☆{level:<3} {title}");
        if !row.subtitle.is_empty() {
            text.push(' ');
            text.push_str(&row.subtitle);
        }
        if !row.artist.is_empty() {
            text.push_str("  / ");
            text.push_str(&row.artist);
        }
        text
    }
}

/// What an option panel shows of its items (design.md "Input", option
/// panels): their values, the chosen preset's displayed gauge by its id
/// (none without a preset), and the order's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelView {
    pub values: game::PanelValues,
    pub gauge: Option<String>,
    pub order: Label,
}

/// The built-in page's lines for option panel `panel` (0 to 2): its
/// heading, then each item of its table with the controls that edit it
/// and its value, as `player.toml` writes it (design.md "Input", option
/// panels). SELECT's panel has no items.
#[must_use]
pub fn panel_lines(panel: usize, v: &PanelView) -> Vec<String> {
    use game::PanelControl::{Down, Key, Up};
    let o = v.values.options;
    let h = o.hispeed();
    let covers = o.covers();
    let on = |b: bool| if b { "on" } else { "off" };
    let cover_name = |k: game::CoverKind| match k {
        game::CoverKind::Sudden => "SUDDEN+",
        game::CoverKind::Lift => "LIFT",
        game::CoverKind::Hidden => "HIDDEN+",
    };
    let cover_key = |k: game::CoverKind| match k {
        game::CoverKind::Sudden => "[covers] sudden",
        game::CoverKind::Lift => "[covers] lift",
        game::CoverKind::Hidden => "[covers] hidden",
    };
    let cover_on_key = |k: game::CoverKind| match k {
        game::CoverKind::Sudden => "[covers] sudden_on",
        game::CoverKind::Lift => "[covers] lift_on",
        game::CoverKind::Hidden => "[covers] hidden_on",
    };
    let rows: Vec<(&[game::PanelControl], &str, String)> = match panel {
        0 => vec![
            (
                &[Key(1), Key(2)],
                "lane_option",
                v.values.lane_option.name().to_owned(),
            ),
            (
                &[Key(3), Key(4)],
                "displayed_gauge",
                v.gauge.clone().unwrap_or_else(|| "-".to_owned()),
            ),
            (
                &[Key(5)],
                "[hispeed] mode",
                match h.mode {
                    game::SpeedMode::Floating => "floating",
                    game::SpeedMode::Classic => "classic",
                }
                .to_owned(),
            ),
            (
                &[Key(6)],
                "[hispeed] reference",
                match h.reference {
                    game::HiSpeedReference::Start => "start",
                    game::HiSpeedReference::Maximum => "max",
                    game::HiSpeedReference::Main => "main",
                    game::HiSpeedReference::Minimum => "min",
                }
                .to_owned(),
            ),
            (
                &[Key(7)],
                Label::PanelOrder.text(),
                v.order.text().to_owned(),
            ),
            (
                &[Down, Up],
                "target",
                Label::Target(v.values.target).text().to_owned(),
            ),
        ],
        1 => vec![(&[Down, Up], "ln_mode", v.values.ln_mode.name().to_owned())],
        _ => vec![
            (
                &[Key(1), Key(2)],
                "[bga] mode",
                match v.values.bga.mode {
                    game::BgaMode::On => "on",
                    game::BgaMode::Autoplay => "autoplay",
                    game::BgaMode::Off => "off",
                }
                .to_owned(),
            ),
            (
                &[Key(3), Key(4)],
                "[bga] expand",
                match v.values.bga.expand {
                    game::BgaExpand::Full => "full",
                    game::BgaExpand::KeepAspect => "keep-aspect",
                    game::BgaExpand::Off => "off",
                }
                .to_owned(),
            ),
            (
                &[Key(5)],
                "on_failure",
                match v.values.on_failure {
                    game::FailureAction::Close => "close",
                    game::FailureAction::PlayToEnd => "play-to-end",
                }
                .to_owned(),
            ),
            (
                &[Key(6)],
                cover_on_key(v.values.cover),
                on(covers.get(v.values.cover).on).to_owned(),
            ),
            (
                &[Key(7)],
                Label::PanelCoverTarget.text(),
                cover_name(v.values.cover).to_owned(),
            ),
            (
                &[Down, Up],
                cover_key(v.values.cover),
                covers.get(v.values.cover).amount.to_string(),
            ),
        ],
    };
    std::iter::once(Message::PanelTitle { panel }.text())
        .chain(rows.iter().map(|(controls, item, value)| {
            Message::PanelItem {
                controls,
                item,
                value,
            }
            .text()
        }))
        .collect()
}

/// `page` with the list's lines given to `lines` (an open panel's,
/// [`panel_lines`]): the title, the search line, the notice and the keys
/// stay.
#[must_use]
pub fn with_panel(mut page: MenuPage, lines: Vec<String>) -> MenuPage {
    let list = 3..PAGE_LINES - 1;
    for (slot, text) in page
        .lines
        .get_mut(list.clone())
        .into_iter()
        .flatten()
        .zip(lines.into_iter().map(Some).chain(std::iter::repeat(None)))
    {
        *slot = MenuLine {
            text: text.unwrap_or_default(),
            style: LineStyle::Chart,
        };
    }
    if page.caret.is_some_and(|c| list.contains(&c.line)) {
        page.caret = None;
    }
    page
}

/// The player's strings a selection skin draws, in the chosen language
/// (docs/stage3.md S10-09d, #176 C10): the results' name holds no query,
/// which a skin reads as data; and the names of `target`, the chosen
/// target, and of the ten before and after it in the list, wrapping
/// (design.md "Personal Bests", Target).
pub fn labels(target: game::ScoreTarget) -> SelectionLabels {
    let name = |k: i32| Label::Target(target.offset(k)).text().to_owned();
    let mut targets = skin_model::TargetNames {
        chosen: name(0),
        ..skin_model::TargetNames::default()
    };
    for (k, (before, after)) in (1..).zip(targets.before.iter_mut().zip(&mut targets.after)) {
        *before = name(-k);
        *after = name(k);
    }
    SelectionLabels {
        all_charts: Label::AllCharts.text().to_owned(),
        search_results: Label::SearchResults.text().to_owned(),
        targets,
    }
}

/// `#PLAYLEVEL` as a number, as a skin draws it
/// ([`crate::imports::facts::level_of`]), 0 when it is absent or reads
/// none.
fn level_value(text: Option<&str>) -> i32 {
    text.map_or(0, crate::imports::facts::level_of)
}

/// The library's preview numbers as a selection skin reads them.
const fn selected_info(i: library::ChartInfoView) -> SelectedInfo {
    SelectedInfo {
        key_taps: i.key_taps,
        key_longs: i.key_longs,
        scratch_taps: i.scratch_taps,
        scratch_longs: i.scratch_longs,
        density_peak: i.density_peak,
        density_end: i.density_end,
        density_end_hundredths: i.density_end_hundredths,
        density_average: i.density_average,
        density_average_hundredths: i.density_average_hundredths,
        total: i.total,
        main_bpm: i.main_bpm,
    }
}

/// The chart's difficulty the library stores, declared or inferred
/// ([`ChartEntry::difficulty`]), when it is 1 to 5.
fn difficulty(e: &ChartEntry) -> Option<u8> {
    Some(e.difficulty).filter(|d| (1..=5).contains(d))
}

/// The largest EX score a chart's summary allows under `preset`: its
/// judgments (taps and long notes, twice under CN and HCN) at the preset's
/// largest EX weight, at most
/// `u32::MAX` as the evaluator's EX score. `None` for a
/// chart that draws, since its best may come from a draw with another note
/// count, and without a summary or a preset.
fn max_ex(e: &ChartEntry, preset: Option<&RulePreset>, ln_mode: bms_model::LnMode) -> Option<u64> {
    if e.random {
        return None;
    }
    let (summary, preset) = (e.summary?, preset?);
    let ex = preset.score.ex;
    let weight = [ex.perfect, ex.great, ex.good, ex.bad, ex.poor]
        .into_iter()
        .max()
        .unwrap_or(0);
    let long = e.ln_mode_in_effect(ln_mode).long_judgments();
    let notes = u64::from(summary.taps) + u64::from(summary.longs) * u64::from(long);
    // The evaluator's EX score saturates at `u32::MAX`.
    Some((notes * u64::from(weight)).min(u64::from(u32::MAX)))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use library::{ChartEntry, Header, Sort};

    use super::{
        Acted, MenuInput, MenuKey, MenuQueue, Observed, Pushed, QUEUED_KEYS, QUEUED_POINTER,
        SelectScreen,
    };
    use crate::menu_screen::LineStyle;

    fn entry(path: &str, title: &str) -> ChartEntry {
        ChartEntry {
            ln_mode: None,
            path: PathBuf::from(path),
            size: 0,
            mtime_ns: 0,
            sha256: [0; 32],
            md5: [0; 16],
            header: Header {
                title: Some(title.to_owned()),
                ..Header::default()
            },
            random: false,
            bga: false,
            summary: None,
            tempo_main: None,
            facts: None,
            rank: None,
            images: None,
            info: None,
            difficulty: 0,
        }
    }

    struct TableImport {
        dir: tempfile::TempDir,
        header: PathBuf,
        lock: PathBuf,
    }

    impl TableImport {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let header = dir.path().join("header.json");
            std::fs::write(&header, r#"{"name": "T", "data_url": "data.json"}"#).unwrap();
            std::fs::write(
                dir.path().join("data.json"),
                format!(r#"[{{"level": "1", "md5": "{}"}}]"#, "ab".repeat(16)),
            )
            .unwrap();
            let root = game::DataRoot::new(dir.path().join("data"));
            std::fs::create_dir_all(root.tables()).unwrap();
            let lock = root.tables().join("tables.lock");
            Self { dir, header, lock }
        }

        fn import(&self) -> Result<(), library::tables::TableError> {
            let root = game::DataRoot::new(self.dir.path().join("data"));
            super::table_store(&root)
                .import(&self.header, None)
                .map(drop)
        }

        fn stored(&self) -> usize {
            let root = game::DataRoot::new(self.dir.path().join("data"));
            super::table_store(&root).load().tables.len()
        }

        fn assert_refused(&self, target: &Path) {
            let e = self.import().unwrap_err();
            assert!(
                matches!(&e, library::tables::TableError::Link(p) if *p == self.lock),
                "{e}"
            );
            assert_eq!(std::fs::read_to_string(target).unwrap(), "kept");
            assert_eq!(self.stored(), 0);
        }
    }

    #[test]
    fn an_import_keeps_an_existing_lock_files_bytes() {
        let t = TableImport::new();
        std::fs::write(&t.lock, "kept").unwrap();
        t.import().unwrap();
        assert_eq!(std::fs::read_to_string(&t.lock).unwrap(), "kept");
        assert_eq!(t.stored(), 1);
    }

    #[test]
    fn a_symbolic_link_at_the_tables_lock_is_refused_and_its_target_kept() {
        let t = TableImport::new();
        let target = t.dir.path().join("other.txt");
        std::fs::write(&target, "kept").unwrap();
        if !crate::log_file::tests::symlink(&target, &t.lock) {
            return;
        }
        t.assert_refused(&target);
    }

    #[test]
    fn a_junction_at_the_tables_lock_is_refused_and_its_folder_kept() {
        let t = TableImport::new();
        let target = t.dir.path().join("other");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("file.txt"), "kept").unwrap();
        let status = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&t.lock)
            .arg(&target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        t.assert_refused(&target.join("file.txt"));
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1);
    }

    #[test]
    fn a_hard_linked_tables_lock_is_refused_and_its_other_name_kept() {
        let t = TableImport::new();
        let target = t.dir.path().join("other.txt");
        std::fs::write(&target, "kept").unwrap();
        std::fs::hard_link(&target, &t.lock).unwrap();
        t.assert_refused(&target);
    }

    /// The selected chart's judgment class from its library entry's rank,
    /// with one validation in plain arithmetic: `#RANK 3` easy,
    /// `#DEFEXRANK 1` very hard (0), `#DEFEXRANK 10` in no class (7),
    /// `#DEFEXRANK 30000000` and `57266231` very easy (22 500 000 and
    /// 42 949 673, past `i32`), no header normal, a refused draw none.
    #[test]
    fn a_table_keeps_no_more_levels_than_a_list_shows() {
        let dir = tempfile::tempdir().unwrap();
        let store = super::table_store(&game::DataRoot::new(dir.path().join("data")));
        let header = dir.path().join("header.json");
        std::fs::write(&header, r#"{"name": "T", "data_url": "data.json"}"#).unwrap();
        let data = |levels: usize| {
            let entries: Vec<String> = (0..levels)
                .map(|i| format!(r#"{{"level": "{i}", "md5": "{}"}}"#, "ab".repeat(16)))
                .collect();
            std::fs::write(
                dir.path().join("data.json"),
                format!("[{}]", entries.join(",")),
            )
            .unwrap();
        };
        data(super::LIMIT + 1);
        assert!(matches!(
            store.import(&header, None),
            Err(library::tables::TableError::TooManyLevels(super::LIMIT))
        ));
        data(super::LIMIT);
        let imported = store.import(&header, None).unwrap();
        let mut s = SelectScreen::new(Vec::new());
        s.set_tables(vec![imported.table]);
        s.place = super::Place::Table(0);
        assert_eq!(s.set_table(), super::Arrived::Listed);
        assert_eq!(s.selectable(), super::LIMIT);
        assert!(!s.more);
    }

    #[test]
    fn the_selected_charts_class_takes_one_validation() {
        use rules::JudgeRank::{DefExRankMilli, Rank};
        let s = SelectScreen::new(Vec::new());
        for (rank, class) in [
            (Some(Some(Rank(3))), Some(3)),
            (Some(Some(DefExRankMilli(1_000))), Some(0)),
            (Some(Some(DefExRankMilli(10_000))), None),
            (Some(Some(DefExRankMilli(30_000_000_000))), Some(4)),
            (Some(Some(DefExRankMilli(57_266_231_000))), Some(4)),
            (Some(None), Some(2)),
            (None, None),
        ] {
            let e = ChartEntry {
                rank,
                ..entry(r"C:\charts\a\1.bms", "a")
            };
            assert_eq!(s.selected_chart(&e).judge_class, class, "{rank:?}");
        }
    }

    /// The selected chart's `#TEXT` and STOP facts are its library entry's,
    /// as a scan of its file stores them (design.md "Loading and Song
    /// Selection", Summaries): a shown `#TEXT` and a kept STOP hold, an
    /// unused `#TEXTxx` and a zero-length STOP do not, and a refused
    /// seed-0 draw has neither.
    #[test]
    fn the_selected_charts_facts_come_from_its_entry() {
        let s = SelectScreen::new(Vec::new());
        for (extra, want) in [
            (
                "#TEXT01 hi\n#00199:01\n#STOP01 48\n#00109:01\n",
                (true, true),
            ),
            ("#TEXT01 hi\n#STOP01 0\n#00109:01\n", (false, false)),
            ("#LNTYPE 2\n", (false, false)),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let text = format!("#BPM 120\n#00111:01\n#00211:01\n{extra}");
            std::fs::write(dir.path().join("a.bms"), text).unwrap();
            let c = s.selected_chart(&scanned(dir.path()));
            assert_eq!((c.text, c.stop), want, "{extra:?}");
        }
    }

    /// The library entry a scan of `dir` stores for its one chart.
    fn scanned(dir: &Path) -> ChartEntry {
        let db = tempfile::tempdir().unwrap();
        let (library, _) = library::Library::open(&db.path().join("library.db")).unwrap();
        library
            .scan(&[dir.to_owned()], library::ScanOptions::default())
            .unwrap()
            .finish()
            .unwrap();
        let mut charts = library.charts().unwrap();
        assert_eq!(charts.len(), 1);
        charts.remove(0)
    }

    /// The class `loaded`'s play import facts and its result's chart give.
    fn played_classes(loaded: &game::Loaded) -> (Option<u8>, Option<u8>) {
        let play = match crate::imports::facts::attempt_facts(loaded, false).judge_class {
            skin_beatoraja::Fact::Known(c) => c.map(skin_beatoraja::JudgeClass::index),
            f => panic!("{f:?}"),
        };
        let result = crate::result_skin::attempt_chart(loaded)
            .resolved(skin_model::ImageFacts::default())
            .judge_class;
        (play, result)
    }

    /// Every screen classes a rank by one rule: for a chart whose rank
    /// every parse reads alike, selection's class, from the rank the
    /// library scan stored for the chart's file, is the class its play's
    /// import facts and its result's chart give, for a `#DEFEXRANK` whose
    /// one validation is 0 (`1`, very hard) or whose product passes `i32`
    /// (`30000000` and `57266231`, very easy), and for ranks every screen
    /// agreed on before.
    #[test]
    fn every_screen_classes_one_rank_alike() {
        let s = SelectScreen::new(Vec::new());
        for (head, class) in [
            ("#DEFEXRANK 1\n", Some(0)),
            ("#DEFEXRANK 30000000\n", Some(4)),
            ("#DEFEXRANK 57266231\n", Some(4)),
            ("#DEFEXRANK 120\n", Some(3)),
            ("#RANK 1\n", Some(1)),
            ("#RANK 4\n", Some(4)),
            ("", Some(2)),
        ] {
            let (dir, loaded) = crate::imports::facts::tests::loaded_kept(head, "beatoraja-style");
            let selection = s.selected_chart(&scanned(dir.path())).judge_class;
            let (play, result) = played_classes(&loaded);
            assert_eq!((selection, play, result), (class, class, class), "{head:?}");
        }
    }

    /// A chart whose rank stands in a `#RANDOM` branch has the class of
    /// each parse's rank: loads under seeds that take its two branches
    /// (`#RANK 0` and `#RANK 4`) give very hard and very easy, each on play
    /// and result alike and each `JudgeClass::of_rank` of that load's rank;
    /// selection gives the class of the library's seed-0 parse, which is
    /// the seed-0 load's.
    #[test]
    fn a_branch_dependent_rank_takes_each_parses_class() {
        const CHART: &str =
            "#RANDOM 2\n#IF 1\n#RANK 0\n#ENDIF\n#IF 2\n#RANK 4\n#ENDIF\n#ENDRANDOM\n";
        let s = SelectScreen::new(Vec::new());
        let mut seen = Vec::new();
        for seed in 0..64 {
            let (dir, loaded) =
                crate::imports::facts::tests::loaded_seeded(CHART, "beatoraja-style", seed);
            let rank = rules::HeaderPolicy::DefExRankFirst
                .read(&loaded.chart().meta.judgment_headers)
                .rank;
            let class =
                skin_beatoraja::JudgeClass::of_rank(rank).map(skin_beatoraja::JudgeClass::index);
            assert_eq!(played_classes(&loaded), (class, class), "seed {seed}");
            if seed == 0 {
                let selection = s.selected_chart(&scanned(dir.path())).judge_class;
                assert_eq!(selection, class, "seed 0");
            }
            if !seen.contains(&class) {
                seen.push(class);
            }
            if seen.len() == 2 {
                break;
            }
        }
        seen.sort_unstable();
        assert_eq!(seen, [Some(0), Some(4)]);
    }

    /// The charts near the cursor go nearest first around the ring, each
    /// row once and never the cursor's own, within the reach; the
    /// all-charts row is passed over, and a short ring stops at its half.
    #[test]
    fn the_charts_near_the_cursor_go_nearest_first_around_the_ring() {
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        let charts: Vec<ChartEntry> = (0..6)
            .map(|i| entry(&format!(r"C:\charts\{i}.bms"), "t"))
            .collect();
        s.set_top(
            library::Level {
                charts,
                ..library::Level::default()
            },
            6,
        );
        let near = |s: &SelectScreen, reach| -> Vec<String> {
            s.charts_near(reach)
                .iter()
                .map(|c| c.path.file_stem().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        // The all-charts row, then charts 0 to 5: the cursor on chart 2.
        assert!(s.move_to(3));
        assert_eq!(near(&s, 16), ["3", "1", "4", "0", "5"]);
        assert_eq!(near(&s, 2), ["3", "1", "4", "0"]);
        assert_eq!(near(&s, 0), Vec::<String>::new());
        // On chart 5, the ring wraps: the all-charts row is passed over.
        assert!(s.move_to(6));
        assert_eq!(near(&s, 16), ["4", "0", "3", "1", "2"]);
        // Two rows: the other once; one row: none; none listed: none.
        s.set_entries(vec![
            entry(r"C:\charts\a.bms", "a"),
            entry(r"C:\charts\b.bms", "b"),
        ]);
        assert_eq!(near(&s, 16), [if s.cursor() == 0 { "b" } else { "a" }]);
        s.set_entries(vec![entry(r"C:\charts\a.bms", "a")]);
        assert!(near(&s, 16).is_empty());
        s.set_entries(Vec::new());
        assert!(near(&s, 16).is_empty());
    }

    fn screen() -> SelectScreen {
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(vec![
            entry(r"C:\charts\a\1.bms", "あ"),
            entry(r"C:\charts\a\2.bms", "い"),
            entry(r"C:\charts\b\3.bms", "う"),
        ]);
        s
    }

    fn key(k: MenuKey) -> MenuInput {
        MenuInput::Key(k)
    }

    /// The controller's menu table: the white keys 1, 3 and 5 confirm, the
    /// white key 7 sends its own event, which steps to the next preset on
    /// the select screen, the black keys 2, 4 and 6 go back; a scratch axis scrolls down
    /// toward higher values and up toward lower ones, a scratch of two
    /// buttons up with the first bound and down with the second, at the
    /// press threshold; without a configured controller there is no menu.
    /// On a result: the arrows switch presets (left and up back, right and
    /// down on), and Enter, Escape, Backspace, F11, F12 and the rest do
    /// nothing; the scratch switches presets, the keys 1 to 4 go back, the
    /// keys 5 and 7 retry and the key 6 does nothing.
    #[test]
    fn result_keys_and_controller_events_map_to_menu_commands() {
        use game::MenuCommand::{Back, NextGauge, NextPreset, PrevPreset, Retry};
        use input::MenuEvent;
        for (key, command) in [
            (MenuKey::Left, Some(PrevPreset)),
            (MenuKey::Up, Some(PrevPreset)),
            (MenuKey::Right, Some(NextPreset)),
            (MenuKey::Down, Some(NextPreset)),
            (MenuKey::Enter, None),
            (MenuKey::Escape, None),
            (MenuKey::Backspace, None),
            (MenuKey::Tab, None),
            (MenuKey::PageUp, None),
            (MenuKey::PageDown, None),
            (MenuKey::Home, None),
            (MenuKey::End, None),
            (MenuKey::PrevPreset, None),
            (MenuKey::NextPreset, None),
        ] {
            assert_eq!(super::result_key(key), command, "{key:?}");
        }
        for slot in game::ReplaySlot::ALL {
            assert_eq!(
                super::result_key(MenuKey::Digit(slot)),
                Some(game::MenuCommand::SaveSlot(slot))
            );
            assert_eq!(super::result_key(MenuKey::Replay(slot)), None);
        }
        for (event, command) in [
            (MenuEvent::Up, Some(PrevPreset)),
            (MenuEvent::Down, Some(NextPreset)),
            (MenuEvent::Key(1), Some(Back)),
            (MenuEvent::Key(2), Some(Back)),
            (MenuEvent::Key(3), Some(Back)),
            (MenuEvent::Key(4), Some(Back)),
            (MenuEvent::Key(5), Some(Retry)),
            (MenuEvent::Key(6), Some(NextGauge)),
            (MenuEvent::Key(7), Some(Retry)),
        ] {
            assert_eq!(super::result_event(event), command, "{event:?}");
        }
    }

    /// The title names the chosen preset; its file's error shows on the
    /// notice line unless a refusal shows there.
    #[test]
    fn the_title_names_the_chosen_preset_and_its_error() {
        let mut s = screen();
        s.set_preset("mine".to_owned(), Some("mine.toml: broken".to_owned()));
        let page = s.page("");
        assert!(
            page.lines[0].text.contains("プリセット: mine"),
            "{}",
            page.lines[0].text
        );
        assert_eq!(page.lines[2].text, "mine.toml: broken");
        s.set_notice(Some("a.bms: refused".to_owned()));
        assert_eq!(s.page("").lines[2].text, "a.bms: refused");
        s.set_notice(None);
        s.set_preset("mine".to_owned(), None);
        assert_eq!(s.page("").lines[2].text, "");
    }

    #[test]
    fn controller_lanes_map_to_menu_events() {
        use eval::ControlId;
        use game::{KeyConfig, LaneKey};
        use input::hid::{HidProduct, axis_control};
        use input::{MenuAction, MenuEvent};

        use super::menu_bindings;

        let product = HidProduct {
            vendor_id: 1,
            product_id: 2,
            interface: None,
        };
        let x = axis_control(0x01, 0x30).0;
        let lane = |control, lane| LaneKey { control, lane };
        let mut lanes: Vec<LaneKey> = (1..=7).map(|n| lane(u32::from(n) + 10, n)).collect();
        lanes.push(lane(x, 0));
        let config = KeyConfig {
            lanes,
            retry: None,
            quit: None,
            ..KeyConfig::default()
        };
        let scratch = game::ScratchConfig {
            relative: Some(false),
            wrap: Some(256),
            press_threshold: 3,
            ..game::ScratchConfig::default()
        };
        let b = menu_bindings(&config, Some(product), &scratch).unwrap();
        assert_eq!(
            (b.product, b.step, b.relative, b.wrap),
            (product, 3, Some(false), Some(256))
        );
        let scratch = game::ScratchConfig::default();
        let press = |e| MenuAction::Press(e);
        let mut want: Vec<(ControlId, MenuAction)> = (1..=7)
            .zip(11..)
            .map(|(k, n)| (ControlId(n), press(MenuEvent::Key(k))))
            .collect();
        want.push((
            ControlId(x),
            MenuAction::Turn {
                forward: MenuEvent::Down,
                backward: MenuEvent::Up,
            },
        ));
        assert_eq!(b.controls, want);
        // The menu direction reversed: the axis scrolls up toward higher
        // values, and nothing else changes.
        let reversed = game::ScratchConfig {
            menu_reversed: true,
            ..scratch
        };
        if let Some((_, turn)) = want.last_mut() {
            *turn = MenuAction::Turn {
                forward: MenuEvent::Up,
                backward: MenuEvent::Down,
            };
        }
        let b = menu_bindings(&config, Some(product), &reversed).unwrap();
        assert_eq!(b.controls, want);
        // A scratch of two buttons, bound after key 1; a third plays the
        // lane but sends nothing.
        let config = KeyConfig {
            lanes: vec![lane(11, 1), lane(20, 0), lane(21, 0), lane(22, 0)],
            retry: None,
            quit: None,
            ..KeyConfig::default()
        };
        let b = menu_bindings(&config, Some(product), &scratch).unwrap();
        assert_eq!(
            b.controls,
            [
                (ControlId(11), press(MenuEvent::Key(1))),
                (ControlId(20), press(MenuEvent::Up)),
                (ControlId(21), press(MenuEvent::Down)),
            ]
        );
        // The menu direction is the axis's alone.
        assert_eq!(
            menu_bindings(&config, Some(product), &reversed)
                .unwrap()
                .controls,
            b.controls
        );
        assert_eq!(menu_bindings(&config, None, &scratch), None);
    }

    /// With no panel open the white keys 1 and 5 confirm, the white key 3
    /// practises on a chart row and confirms on any other, the white key 7
    /// steps the preset and the black keys go back (design.md "Controller
    /// Play Loop", selection); under a panel each key and the scratch are
    /// its own control, and the window's Up and Down the scratch's steps
    /// (design.md "Input", option panels).
    #[test]
    fn controller_events_map_to_keys_and_panel_controls() {
        use game::PanelControl;
        use input::MenuEvent;

        use super::{event_key, key_panel_control, panel_control};

        for (n, key) in [
            (1, MenuKey::Enter),
            (2, MenuKey::Escape),
            (3, MenuKey::PracticeOrEnter),
            (4, MenuKey::Escape),
            (5, MenuKey::Enter),
            (6, MenuKey::Escape),
            (7, MenuKey::NextPreset),
        ] {
            assert_eq!(event_key(MenuEvent::Key(n)), key, "key {n}");
            assert_eq!(panel_control(MenuEvent::Key(n)), PanelControl::Key(n));
        }
        assert_eq!(event_key(MenuEvent::Up), MenuKey::Up);
        assert_eq!(event_key(MenuEvent::Down), MenuKey::Down);
        assert_eq!(panel_control(MenuEvent::Up), PanelControl::Up);
        assert_eq!(panel_control(MenuEvent::Down), PanelControl::Down);
        assert_eq!(key_panel_control(MenuKey::Up), Some(PanelControl::Up));
        assert_eq!(key_panel_control(MenuKey::Down), Some(PanelControl::Down));
        for key in [
            MenuKey::Left,
            MenuKey::Right,
            MenuKey::Enter,
            MenuKey::PageDown,
            MenuKey::Order,
        ] {
            assert_eq!(key_panel_control(key), None, "{key:?}");
        }
    }

    /// The navigation keys move the cursor around the list, Enter chooses
    /// the chart under it, and the order keys cycle the four orders.
    #[test]
    fn menu_keys_move_order_and_choose() {
        let mut s = screen();
        // Up from the first chart is the last.
        assert_eq!(s.input(key(MenuKey::Up)), Acted::Changed);
        assert_eq!(
            s.input(key(MenuKey::Enter)),
            Acted::Choose(PathBuf::from(r"C:\charts\b\3.bms"))
        );
        assert_eq!(s.input(key(MenuKey::Down)), Acted::Changed);
        assert_eq!(s.input(key(MenuKey::Down)), Acted::Changed);
        assert_eq!(s.input(key(MenuKey::End)), Acted::Changed);
        assert_eq!(
            s.input(key(MenuKey::Enter)),
            Acted::Choose(PathBuf::from(r"C:\charts\b\3.bms"))
        );
        assert_eq!(s.input(key(MenuKey::Home)), Acted::Changed);
        assert_eq!(s.search().sort, Sort::Title);
        assert_eq!(s.input(key(MenuKey::Order)), Acted::Search);
        assert_eq!(s.search().sort, Sort::Artist);
        assert_eq!(s.input(key(MenuKey::OrderBack)), Acted::Search);
        assert_eq!(s.input(key(MenuKey::OrderBack)), Acted::Search);
        assert_eq!(s.search().sort, Sort::Modified);
        assert!(s.search().by_folder);
        // At Top, Back has nowhere to go.
        assert_eq!(s.input(key(MenuKey::Backspace)), Acted::Nothing);
        assert_eq!(s.input(key(MenuKey::Escape)), Acted::Nothing);
    }

    /// Right acts as Enter and Left as Escape (design.md "Controller Play
    /// Loop", selection): Right enters the "all charts" row and chooses a
    /// chart, Left leaves the place and does nothing at Top. The
    /// controller's white key 3 enters a row that is no chart, as Enter
    /// does, and practises a chart, as P does, which on the other row does
    /// nothing.
    #[test]
    fn the_arrows_walk_the_places_and_key_3_practises_a_chart() {
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        let charts: Vec<ChartEntry> = (0..2)
            .map(|i| entry(&format!(r"C:\charts\{i}.bms"), "t"))
            .collect();
        s.set_top(
            library::Level {
                charts,
                ..library::Level::default()
            },
            2,
        );
        assert_eq!(s.cursor(), 0, "on the all-charts row");
        assert_eq!(s.input(key(MenuKey::Left)), Acted::Nothing, "Top stays");
        assert_eq!(s.input(key(MenuKey::Practice)), Acted::Nothing);
        for enter in [MenuKey::Right, MenuKey::PracticeOrEnter] {
            assert_eq!(s.input(key(enter)), Acted::Search, "{enter:?} enters");
            assert!(matches!(s.list_query(), super::ListQuery::Search(_)));
            assert_eq!(s.input(key(MenuKey::Left)), Acted::Search, "and leaves");
            assert!(matches!(s.list_query(), super::ListQuery::Top { .. }));
        }
        assert!(s.move_to(1));
        let chart = PathBuf::from(r"C:\charts\0.bms");
        assert_eq!(s.input(key(MenuKey::Right)), Acted::Choose(chart.clone()));
        assert_eq!(
            s.input(key(MenuKey::PracticeOrEnter)),
            Acted::Practice(chart)
        );
    }

    /// The built-in page lists the open panel's items with the controls
    /// that edit them and their values, in place of the list; the title,
    /// the search line, the notice and the keys stay.
    #[test]
    fn the_built_in_page_lists_the_open_panels_items() {
        let view = super::PanelView {
            values: game::PanelValues {
                assist: bms_model::AssistOptions::NONE,
                options: game::PlayOptions::default(),
                lane_option: game::LaneOptionSetting::RRandom,
                ln_mode: game::LnModeSetting::Cn,
                gauge: 0,
                gauges: 2,
                target: game::ScoreTarget::Max,
                on_failure: game::FailureAction::Close,
                bga: game::BgaSettings::default(),
                cover: game::CoverKind::Lift,
            },
            gauge: Some("normal".to_owned()),
            order: crate::ui_text::Label::SortArtist,
        };
        assert_eq!(
            super::panel_lines(0, &view),
            [
                "オプションパネル 1 (START)",
                "  白1/黒2  lane_option: r-random",
                "  白3/黒4  displayed_gauge: normal",
                "  白5  [hispeed] mode: floating",
                "  黒6  [hispeed] reference: start",
                "  白7  並び順: アーティスト",
                "  皿↓/皿↑  target: MAX",
            ]
        );
        assert_eq!(
            super::panel_lines(1, &view),
            ["オプションパネル 2 (SELECT)", "  皿↓/皿↑  ln_mode: cn"]
        );
        assert_eq!(
            super::panel_lines(2, &view),
            [
                "オプションパネル 3 (START+SELECT)",
                "  白1/黒2  [bga] mode: on",
                "  白3/黒4  [bga] expand: keep-aspect",
                "  白5  on_failure: close",
                "  黒6  [covers] lift_on: off",
                "  白7  カバー対象: LIFT",
                "  皿↓/皿↑  [covers] lift: 0",
            ]
        );
        let s = screen();
        let plain = s.page("");
        let page = super::with_panel(s.page(""), super::panel_lines(2, &view));
        assert_eq!(page.lines.len(), plain.lines.len());
        assert_eq!(page.lines[..3], plain.lines[..3]);
        assert_eq!(page.lines.last(), plain.lines.last());
        assert_eq!(page.lines[3].text, "オプションパネル 3 (START+SELECT)");
        assert_eq!(page.lines[10].text, "");
    }

    #[test]
    fn the_replay_keys_play_the_cursor_chart_s_slot_back() {
        let mut s = screen();
        s.input(key(MenuKey::Down));
        let sha256 = s.selected().unwrap().sha256;
        s.set_notice(Some("refused".to_owned()));
        let [one, two, three, four] = game::ReplaySlot::ALL;
        assert_eq!(
            s.input(key(MenuKey::Replay(four))),
            Acted::Replay {
                path: PathBuf::from(r"C:\charts\a\2.bms"),
                sha256,
                slot: four,
            }
        );
        assert_eq!(s.page("").lines[2].text, "");
        assert_eq!(s.search().sort, Sort::Title);
        assert_eq!(
            s.input(key(MenuKey::Replay(two))),
            Acted::Replay {
                path: PathBuf::from(r"C:\charts\a\2.bms"),
                sha256,
                slot: two,
            }
        );
        assert_eq!(s.search().sort, Sort::Title, "Shift+2 is no order key");
        assert_eq!(s.input(key(MenuKey::Digit(one))), Acted::Nothing);
        assert_eq!(s.input(key(MenuKey::Digit(two))), Acted::Search);
        assert_eq!(s.search().sort, Sort::Artist);
        assert_eq!(s.input(key(MenuKey::Digit(three))), Acted::LnMode);
        assert!(super::acts_under_panel(MenuKey::Digit(three), None));
        for panel in 0..game::PANELS {
            assert!(!super::acts_under_panel(MenuKey::Digit(three), Some(panel)));
            assert!(super::acts_under_panel(MenuKey::Digit(two), Some(panel)));
        }
        assert_eq!(s.input(key(MenuKey::Tab)), Acted::Focus(true));
        assert_eq!(s.input(key(MenuKey::Replay(one))), Acted::Nothing);
        let mut empty = SelectScreen::new(Vec::new());
        assert_eq!(empty.input(key(MenuKey::Replay(one))), Acted::Nothing);
        assert!(!super::acts_under_panel(MenuKey::Replay(one), Some(0)));
    }

    /// P picks the chart under the cursor for practice; while the search
    /// box has focus it picks nothing, its letter arriving as text; with
    /// nothing listed it does nothing.
    #[test]
    fn practice_key_picks_the_chart_under_the_cursor() {
        let mut s = screen();
        s.input(key(MenuKey::Down));
        s.set_notice(Some("refused".to_owned()));
        assert_eq!(
            s.input(key(MenuKey::Practice)),
            Acted::Practice(PathBuf::from(r"C:\charts\a\2.bms"))
        );
        assert_eq!(s.page("").lines[2].text, "");
        assert_eq!(s.input(key(MenuKey::Tab)), Acted::Focus(true));
        assert_eq!(s.input(key(MenuKey::Practice)), Acted::Nothing);
        assert_eq!(s.input(MenuInput::Text("p".to_owned())), Acted::Search);
        assert_eq!(s.search().text, "p");
        assert_eq!(super::result_key(MenuKey::Practice), None);
        let mut empty = SelectScreen::new(Vec::new());
        assert_eq!(empty.input(key(MenuKey::Practice)), Acted::Nothing);
    }

    /// Text reaches the search box only while it has focus; the IME's
    /// composition shows until it is committed, and its keys are its own.
    #[test]
    fn text_goes_to_the_search_box_only_while_it_has_focus() {
        let mut s = screen();
        assert_eq!(s.input(MenuInput::Text("z".to_owned())), Acted::Nothing);
        assert_eq!(s.search().text, "");
        assert_eq!(s.input(key(MenuKey::Tab)), Acted::Focus(true));
        assert_eq!(s.input(MenuInput::Text("a".to_owned())), Acted::Search);
        assert_eq!(
            s.input(MenuInput::Preedit("にほ".to_owned())),
            Acted::Changed
        );
        assert_eq!(s.input(key(MenuKey::Enter)), Acted::Nothing);
        assert!(s.page("").lines[1].text.contains("aにほ"));
        assert_eq!(s.input(MenuInput::Preedit(String::new())), Acted::Changed);
        assert_eq!(s.input(MenuInput::Text("日本".to_owned())), Acted::Search);
        assert_eq!(s.search().text, "a日本");
        assert_eq!(s.input(key(MenuKey::Backspace)), Acted::Search);
        assert_eq!(s.search().text, "a日");
        // Enter leaves the box; it chooses nothing.
        assert_eq!(s.input(key(MenuKey::Enter)), Acted::Focus(false));
        assert!(!s.searching());
        assert_eq!(s.input(MenuInput::Text("x".to_owned())), Acted::Nothing);
    }

    /// A full queue drops and counts keys only: committed text and the
    /// IME's last composition, its end included, always arrive, joined or
    /// replaced rather than queued one by one.
    #[test]
    fn the_menu_queue_keeps_text_and_the_end_of_a_composition() {
        let q = MenuQueue::default();
        for _ in 0..QUEUED_KEYS + 3 {
            q.push(key(MenuKey::Down));
        }
        q.push(MenuInput::Preedit("に".to_owned()));
        q.push(MenuInput::Preedit("にほ".to_owned()));
        q.push(MenuInput::Preedit(String::new()));
        q.push(MenuInput::Text("日".to_owned()));
        q.push(MenuInput::Text("本".to_owned()));
        q.push(key(MenuKey::Escape));
        assert_eq!(q.dropped(), 4);
        let all: Vec<MenuInput> = std::iter::from_fn(|| q.pop()).collect();
        assert_eq!(all.len(), QUEUED_KEYS + 2);
        assert_eq!(
            all[QUEUED_KEYS..],
            [
                MenuInput::Preedit(String::new()),
                MenuInput::Text("日本".to_owned())
            ]
        );
    }

    fn press(button: skin_model::Button, word: u64) -> MenuInput {
        MenuInput::Pointer {
            button,
            at: [1, 2],
            word,
        }
    }

    /// The pointer's entries are bounded apart from the keys: a full key
    /// bound admits presses, and the 65th pointer entry is refused while
    /// keys still go in. Admission returns the presses admitted so far.
    #[test]
    fn the_pointer_is_admitted_apart_from_the_keys() {
        let q = MenuQueue::default();
        for _ in 0..QUEUED_KEYS {
            assert!(q.push_stamped(key(MenuKey::Down), None).queued().is_some());
        }
        assert_eq!(q.push_stamped(key(MenuKey::Down), None), Pushed::Full);
        assert_eq!(q.dropped(), 1);
        for n in 1..=QUEUED_POINTER as u64 {
            assert_eq!(
                q.push_stamped(press(skin_model::Button::Left, 3), None),
                Pushed::Queued(n)
            );
        }
        assert_eq!(
            q.push_stamped(press(skin_model::Button::Left, 3), None),
            Pushed::Full
        );
        let notch = MenuInput::Wheel {
            notches: 1,
            word: 3,
        };
        assert_eq!(q.push_stamped(notch.clone(), None), Pushed::Full);
        // A refused pointer entry is not a dropped key.
        assert_eq!(q.dropped(), 1);
        // The keys taken out free no pointer room; a press taken out does.
        for _ in 0..QUEUED_KEYS {
            assert_eq!(q.pop(), Some(key(MenuKey::Down)));
        }
        assert_eq!(q.push_stamped(notch.clone(), None), Pushed::Full);
        assert_eq!(q.pop(), Some(press(skin_model::Button::Left, 3)));
        assert_eq!(q.presses_taken(), 1);
        assert!(q.push_stamped(notch, None).queued().is_some());
    }

    /// A notch joins the notch queued just before it under the same word
    /// and stamp, saturating; anything between, or another word, starts a
    /// new entry. Order among keys and presses is kept.
    #[test]
    fn notches_join_and_the_order_stays() {
        let q = MenuQueue::default();
        let wheel = |notches, word| MenuInput::Wheel { notches, word };
        q.push(wheel(2, 3));
        q.push(wheel(-1, 3));
        q.push(wheel(i32::MAX, 3));
        q.push(wheel(1, 5));
        q.push(key(MenuKey::Down));
        q.push(wheel(1, 5));
        q.push(press(skin_model::Button::Right, 5));
        q.push(wheel(1, 5));
        let stamp = Observed {
            stamp: input::Ingress::INITIAL,
            at: bms_model::TimeUs(0),
        };
        // Another stamp: not joined.
        assert!(q.push_stamped(wheel(1, 5), Some(stamp)).queued().is_some());
        let all: Vec<MenuInput> = std::iter::from_fn(|| q.pop()).collect();
        assert_eq!(
            all,
            [
                wheel(i32::MAX, 3),
                wheel(1, 5),
                key(MenuKey::Down),
                wheel(1, 5),
                press(skin_model::Button::Right, 5),
                wheel(1, 5),
                wheel(1, 5),
            ]
        );
        assert_eq!(q.presses_taken(), 1);
    }

    /// design.md "Input", Menu input: every input the window observed by
    /// the refusal bound is refused uncounted, a press, a notch, text and a
    /// composition as a key is, before it could join one queued before it;
    /// the cut at a reading drops what was queued by it, so a notch or text
    /// observed after it never joins one observed before, and refuses what
    /// comes of it later.
    #[test]
    fn the_bound_refuses_every_input_by_its_observation() {
        let q = MenuQueue::default();
        let at = |us| {
            Some(Observed {
                stamp: input::Ingress::INITIAL,
                at: bms_model::TimeUs(us),
            })
        };
        let wheel = |notches| MenuInput::Wheel { notches, word: 3 };
        let text = |t: &str| MenuInput::Text(t.to_owned());
        let all = [
            key(MenuKey::Enter),
            press(skin_model::Button::Left, 3),
            wheel(1),
            text("a"),
            MenuInput::Preedit("b".to_owned()),
        ];
        q.refuse_until(bms_model::TimeUs(i64::MAX));
        for input in all.clone() {
            assert_eq!(q.push_stamped(input, at(100)), Pushed::Refused);
        }
        assert_eq!((q.queued(), q.dropped()), (0, 0));
        // Unrefused, a notch and text queue before the cut, and the same
        // kinds come after it under the same stamp.
        q.refuse_until(bms_model::TimeUs(i64::MIN));
        assert!(q.push_stamped(wheel(2), at(900)).queued().is_some());
        assert!(q.push_stamped(text("x"), at(950)).queued().is_some());
        assert_eq!(q.cut(|| bms_model::TimeUs(1_000)), bms_model::TimeUs(1_000));
        assert_eq!(q.queued(), 0);
        assert!(q.push_stamped(text("y"), at(1_100)).queued().is_some());
        assert!(q.push_stamped(wheel(1), at(1_150)).queued().is_some());
        // Observed by the cut, published after it: refused, joining nothing.
        for input in all {
            assert_eq!(q.push_stamped(input, at(990)), Pushed::Refused);
        }
        assert!(q.push_stamped(wheel(1), at(1_200)).queued().is_some());
        assert_eq!(q.pop(), Some(text("y")));
        assert_eq!(q.pop(), Some(wheel(2)));
        assert_eq!(q.pop(), None);
        assert_eq!(q.dropped(), 0);
    }

    /// The storage is reserved once for both bounds and kept: filling both
    /// grows nothing, and the decision screen's take keeps it.
    #[test]
    fn the_queue_keeps_its_reserved_storage() {
        let q = MenuQueue::default();
        let reserved = q.capacity();
        assert!(reserved >= QUEUED_KEYS + QUEUED_POINTER);
        for _ in 0..QUEUED_POINTER {
            q.push(press(skin_model::Button::Left, 3));
            q.push(key(MenuKey::Escape));
        }
        assert_eq!(q.capacity(), reserved);
        assert_eq!(
            q.take_presses(bms_model::TimeUs(0)),
            game::DecisionPresses::default()
        );
        assert_eq!(q.capacity(), reserved);
        assert_eq!(q.pop(), None);
        // Every press taken out is counted, however.
        assert_eq!(q.presses_taken(), QUEUED_POINTER as u64);
        // Emptied, it admits a full bound again.
        for _ in 0..QUEUED_POINTER {
            assert!(
                q.push_stamped(press(skin_model::Button::Left, 3), None)
                    .queued()
                    .is_some()
            );
        }
        assert!(q.front_is_pointer());
    }

    /// The list is grouped under folder headings, the cursor's chart is
    /// marked, and a new search keeps the cursor on its chart.
    #[test]
    fn the_page_groups_by_folder_and_keeps_the_cursor() {
        let mut s = screen();
        s.input(key(MenuKey::Down));
        let page = s.page("");
        let list: Vec<(&str, LineStyle)> = page.lines[3..7]
            .iter()
            .map(|l| (l.text.as_str(), l.style))
            .collect();
        assert_eq!(list[0], ("▼ a", LineStyle::Folder));
        assert_eq!(list[1].1, LineStyle::Chart);
        assert!(list[2].0.ends_with("い") && list[2].1 == LineStyle::Cursor);
        assert_eq!(list[3], ("▼ b", LineStyle::Folder));
        s.set_entries(vec![
            entry(r"C:\charts\a\0.bms", "ん"),
            entry(r"C:\charts\a\2.bms", "い"),
        ]);
        assert_eq!(s.selected().unwrap().path, Path::new(r"C:\charts\a\2.bms"));
        // Its chart gone, the cursor stays within the list.
        s.set_entries(vec![entry(r"C:\charts\a\0.bms", "ん")]);
        assert_eq!(s.selected().unwrap().path, Path::new(r"C:\charts\a\0.bms"));
        assert!(s.select_path(Path::new(r"C:\charts\a\0.bms")));
        assert!(!s.select_path(Path::new(r"C:\charts\a\9.bms")));
    }

    /// `n` charts in `folder`, in the order a search lists them.
    fn folder(folder: &str, n: usize) -> Vec<ChartEntry> {
        (0..n)
            .map(|i| {
                let name = format!("{folder}{i:02}");
                entry(&format!(r"C:\charts\{folder}\{name}.bms"), &name)
            })
            .collect()
    }

    /// The listing of `folders`' charts, each `(folder, n)`, without the
    /// charts titled in `gone`.
    fn listing(folders: &[(&str, usize)], gone: &[&str]) -> Vec<ChartEntry> {
        folders
            .iter()
            .flat_map(|&(f, n)| folder(f, n))
            .filter(|e| !gone.contains(&e.header.title.as_deref().unwrap()))
            .collect()
    }

    /// The chart under the cursor and the list's line it is drawn on.
    fn drawn(s: &SelectScreen) -> (String, usize) {
        let page = s.page("");
        let at = page
            .lines
            .iter()
            .position(|l| l.style == LineStyle::Cursor)
            .unwrap();
        let title = s.selected().unwrap().header.title.clone().unwrap();
        assert!(
            page.lines[at].text.ends_with(&title),
            "{:?}",
            page.lines[at]
        );
        // The title, the search box and the notice come first.
        (title, at - 3)
    }

    /// Charts listed above the cursor keep it on its chart and its line:
    /// the list scrolls down by what was inserted.
    #[test]
    fn charts_listed_above_keep_the_cursor_on_its_chart_and_line() {
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(listing(&[("m", 30)], &[]));
        assert_eq!(drawn(&s), ("m00".to_owned(), 1));
        s.input(key(MenuKey::Down));
        assert_eq!(drawn(&s), ("m01".to_owned(), 2));
        s.set_entries(listing(&[("a", 5), ("m", 30)], &[]));
        assert_eq!(drawn(&s), ("m01".to_owned(), 2));
        s.set_entries(listing(&[("a", 9), ("b", 1), ("m", 30)], &[]));
        assert_eq!(drawn(&s), ("m01".to_owned(), 2));
    }

    /// Charts listed below the cursor keep it on its line, even where the
    /// list's end held it there.
    #[test]
    fn charts_listed_below_keep_the_cursor_on_its_chart_and_line() {
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(listing(&[("m", 30)], &[]));
        s.input(key(MenuKey::End));
        assert_eq!(drawn(&s), ("m29".to_owned(), 19));
        s.set_entries(listing(&[("m", 30), ("z", 10)], &[]));
        assert_eq!(drawn(&s), ("m29".to_owned(), 19));
        s.input(key(MenuKey::Home));
        s.set_entries(listing(&[("m", 30), ("z", 20)], &[]));
        assert_eq!(drawn(&s), ("m00".to_owned(), 1));
    }

    /// Charts listed above and below at once keep the cursor on its chart
    /// and line.
    #[test]
    fn charts_listed_above_and_below_keep_the_cursor_on_its_chart_and_line() {
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(listing(&[("m", 30)], &[]));
        s.input(key(MenuKey::End));
        s.set_entries(listing(&[("a", 4), ("m", 30), ("z", 3)], &[]));
        assert_eq!(drawn(&s), ("m29".to_owned(), 19));
        s.input(key(MenuKey::Home));
        for _ in 0..12 {
            s.input(key(MenuKey::Down));
        }
        let at = drawn(&s);
        s.set_entries(listing(&[("a", 6), ("b", 2), ("m", 30), ("z", 9)], &[]));
        assert_eq!(drawn(&s), at);
    }

    /// When the chart under the cursor is no longer listed, the cursor
    /// moves to the nearest chart after it that still is, else the nearest
    /// before it, on the same line.
    #[test]
    fn a_gone_chart_moves_the_cursor_to_its_nearest_neighbour() {
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(listing(&[("m", 30)], &[]));
        for _ in 0..5 {
            s.input(key(MenuKey::Down));
        }
        assert_eq!(drawn(&s), ("m05".to_owned(), 6));
        s.set_entries(listing(&[("a", 3), ("m", 30)], &["m05", "m06"]));
        assert_eq!(drawn(&s), ("m07".to_owned(), 6));
        s.input(key(MenuKey::End));
        let (_, line) = drawn(&s);
        s.set_entries(listing(
            &[("a", 5), ("m", 30)],
            &["m05", "m06", "m28", "m29"],
        ));
        assert_eq!(drawn(&s), ("m27".to_owned(), line));
    }

    /// An empty list that gains charts puts the cursor on the first.
    #[test]
    fn an_empty_list_gaining_charts_selects_the_first() {
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(Vec::new());
        assert!(s.selected().is_none());
        s.set_entries(listing(&[("m", 30)], &[]));
        assert_eq!(drawn(&s), ("m00".to_owned(), 1));
    }

    /// The rule of restoration over rows of any kind: with `[a, b, c]` saved on
    /// `b`, `b` gone and `bb` new, `c`; a new row is never picked; before the
    /// saved row when nothing after it remains; else the first.
    #[test]
    fn a_saved_list_finds_its_row_by_the_one_rule() {
        use std::collections::HashMap;

        use super::{RowId, Saved};
        let chart = |n: &str| RowId::Chart(PathBuf::from(n));
        let saved = Saved {
            order: vec![RowId::All, chart("a"), chart("b"), chart("c")],
            at: 2,
            line: 0,
        };
        let fresh = |ids: Vec<RowId>| -> HashMap<RowId, usize> {
            ids.into_iter().enumerate().map(|(i, id)| (id, i)).collect()
        };
        for (ids, at) in [
            (vec![RowId::All, chart("a"), chart("b"), chart("c")], 2),
            (vec![RowId::All, chart("a"), chart("bb"), chart("c")], 3),
            (vec![RowId::All, chart("a"), chart("bb")], 1),
            (vec![chart("z"), RowId::All], 1),
            (vec![chart("z")], 0),
            (Vec::new(), 0),
        ] {
            assert_eq!(saved.resolve(&fresh(ids.clone())), at, "{ids:?}");
        }
    }

    /// Past [`LIMIT`](super::LIMIT) rows a level lists the first and says so,
    /// its count naming what is under it.
    #[test]
    fn a_top_past_the_limit_says_so() {
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        let charts = (0..=super::LIMIT)
            .map(|i| entry(&format!(r"C:\charts\{i}.bms"), "t"))
            .collect();
        s.set_top(
            library::Level {
                charts,
                ..library::Level::default()
            },
            5_001,
        );
        assert_eq!(s.listed(), super::LIMIT);
        assert_eq!(
            s.page("").lines[0].text,
            "曲選択  5000以上 譜面  並び順: タイトル  プリセット:   "
        );
    }

    /// The page's fixed wording in full: the title with each order and
    /// the library's status, the idle and the editing search line with a
    /// non-ASCII query, the results' title, both empty lists and the keys.
    #[test]
    fn page_wording() {
        let mut s = SelectScreen::new(Vec::new());
        s.set_preset("自作".to_owned(), None);
        let page = s.page("スキャン中");
        assert_eq!(
            page.lines[0].text,
            "曲選択  0 譜面  並び順: タイトル  プリセット: 自作  スキャン中"
        );
        assert_eq!(page.lines[1].text, "検索 (Tab): ");
        assert_eq!(
            page.lines[3].text,
            "譜面がありません (device.toml の [library] roots)"
        );
        assert_eq!(
            page.lines[super::PAGE_LINES - 1].text,
            "↑↓ 選択  Enter/→ 決定  Esc/← 戻る  P 練習  Tab 検索  2 並び順  F11/F12 プリセット  F1-F8 設定  ウィンドウを閉じて終了"
        );
        for order in ["アーティスト", "レベル", "更新日", "タイトル"] {
            s.input(key(MenuKey::Order));
            assert_eq!(
                s.page("").lines[0].text,
                format!("曲選択  0 譜面  並び順: {order}  プリセット: 自作  ")
            );
        }
        s.input(key(MenuKey::Tab));
        s.input(MenuInput::Text("日本".to_owned()));
        let page = s.page("");
        assert_eq!(page.lines[1].text, "検索: 日本_");
        assert_eq!(
            page.lines[0].text,
            "曲選択  検索結果  0 譜面  並び順: タイトル  プリセット: 自作  "
        );
        assert_eq!(page.lines[3].text, "見つかりません");
        s.input(key(MenuKey::Enter));
        assert_eq!(s.page("").lines[1].text, "検索 (Tab): 日本");
    }

    /// Each chart line starts with the chart's lamp and best EX under the
    /// chosen preset: blank for a chart never played under it, `-` for one
    /// whose plays set no best.
    #[test]
    fn chart_line_shows_lamp_and_ex_of_the_chosen_preset() {
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        let mut scored = entry(r"C:\charts\a\1.bms", "あ");
        scored.sha256 = [1; 32];
        scored.header.playlevel = Some("12".to_owned());
        let mut no_best = entry(r"C:\charts\a\2.bms", "い");
        no_best.sha256 = [2; 32];
        let unplayed = entry(r"C:\charts\a\3.bms", "う");
        s.set_entries(vec![scored, no_best, unplayed]);
        let preset = rules::tapestry();
        s.set_bests_preset(Some(preset.clone()));
        let hard = preset
            .gauges
            .iter()
            .position(|g| g.id == "survival")
            .unwrap();
        s.set_bests(
            bms_model::LnMode::Ln,
            std::collections::HashMap::from([
                (
                    [1; 32],
                    library::Score {
                        assist: None,
                        plays: 3,
                        clears: 0,
                        best: Some(library::Best {
                            ex: 1234,
                            bp: 5,
                            cleared: vec![1 << hard],
                            combo_lamp: eval::ComboLamp::None,
                            ..Default::default()
                        }),
                    },
                ),
                (
                    [2; 32],
                    library::Score {
                        assist: None,
                        plays: 2,
                        clears: 0,
                        best: None,
                    },
                ),
            ]),
        );
        let page = s.page("");
        let lines: Vec<&str> = page.lines[4..7].iter().map(|l| l.text.as_str()).collect();
        assert_eq!(
            lines,
            [
                "    SURVIVAL     1234 ☆12  あ",
                "    -               - ☆-   い",
                "                      ☆-   う",
            ]
        );
    }

    fn view_keys(view: &skin_model::SelectionView) -> Vec<String> {
        use skin_model::RowKey;
        view.rows
            .iter()
            .map(|r| match &r.key {
                RowKey::All => "all".to_owned(),
                RowKey::Folder(f) => format!("folder {}", f.path().display()),
                RowKey::Heading(f) => format!("heading {}", f.path().display()),
                RowKey::Chart(p) => p.file_name().unwrap().to_string_lossy().into_owned(),
                RowKey::Table { table, level } => format!("table {table} {level:?}"),
            })
            .collect()
    }

    /// The window holds at most `MAX_VISIBLE_ROWS` rows with the cursor's
    /// inside, as many above and below as asked and the list has, headings
    /// included; the position is exact over the selectable rows, none under
    /// two.
    #[test]
    fn the_view_is_a_bounded_window_around_the_cursor() {
        use skin_model::{MAX_VISIBLE_ROWS, Ratio, RowKey, RowKind};
        let empty = SelectScreen::new(Vec::new()).view(10, 10, true);
        assert_eq!(
            (empty.rows.len(), empty.cursor, empty.position),
            (0, None, None)
        );
        let mut one = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        one.set_entries(folder("a", 1));
        let v = one.view(10, 10, true);
        assert_eq!(view_keys(&v), [r"heading C:\charts\a", "a00.bms"]);
        assert_eq!(v.rows[0].kind, RowKind::Heading);
        assert_eq!(v.rows[0].title, "a");
        assert_eq!((v.cursor, v.position), (Some(1), None));
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
        s.set_entries(names.iter().flat_map(|f| folder(f, 10)).collect());
        // At the start: the first heading, then the cursor's chart.
        let v = s.view(100, 100, true);
        assert_eq!(v.rows.len(), MAX_VISIBLE_ROWS);
        assert_eq!(v.cursor, Some(1));
        assert_eq!(v.position, Ratio::new(0, 99));
        // In the middle, as asked.
        for _ in 0..45 {
            s.input(key(MenuKey::Down));
        }
        let v = s.view(2, 3, true);
        assert_eq!(
            view_keys(&v),
            [
                "e03.bms", "e04.bms", "e05.bms", "e06.bms", "e07.bms", "e08.bms"
            ]
        );
        assert_eq!((v.cursor, v.position), (Some(2), Ratio::new(45, 99)));
        // At the end.
        s.input(key(MenuKey::End));
        let v = s.view(100, 100, true);
        assert_eq!(v.rows.len(), MAX_VISIBLE_ROWS);
        assert_eq!(v.cursor, Some(MAX_VISIBLE_ROWS - 1));
        assert_eq!(
            v.rows[MAX_VISIBLE_ROWS - 1].key,
            RowKey::Chart(PathBuf::from(r"C:\charts\j\j09.bms"))
        );
        assert_eq!(v.position, Ratio::new(99, 99));
    }

    /// The cursor's row (or `None`), the step's answer and the `scratch`
    /// cues it asked for, after `k`.
    fn step(s: &mut SelectScreen, k: MenuKey) -> (Acted, usize, u32) {
        let mut cues = super::SelectCues::default();
        let acted = s.input_cued(key(k), &mut cues);
        (acted, s.cursor(), cues.count(audio::SystemKind::Scratch))
    }

    /// Up and Down step around the list's ring, past either end to the
    /// other; Page Up and Page Down stop at the first or last row and from
    /// that row go to the other end; one `scratch` each. Home and End go
    /// to the first and last row, sounding only when they move.
    // Source: SF-016
    #[test]
    fn the_arrow_and_page_keys_step_around_the_ring() {
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(folder("a", 4));
        assert_eq!(step(&mut s, MenuKey::Up), (Acted::Changed, 3, 1));
        assert_eq!(step(&mut s, MenuKey::Down), (Acted::Changed, 0, 1));
        // A page from row 2 stops at the last row, and from there wraps.
        assert!(s.move_to(2));
        assert_eq!(step(&mut s, MenuKey::PageDown), (Acted::Changed, 3, 1));
        assert_eq!(step(&mut s, MenuKey::PageDown), (Acted::Changed, 0, 1));
        // A page back from row 1 stops at the first row, and from there
        // wraps.
        assert!(s.move_to(1));
        assert_eq!(step(&mut s, MenuKey::PageUp), (Acted::Changed, 0, 1));
        assert_eq!(step(&mut s, MenuKey::PageUp), (Acted::Changed, 3, 1));
        assert_eq!(step(&mut s, MenuKey::Home), (Acted::Changed, 0, 1));
        assert_eq!(step(&mut s, MenuKey::Home), (Acted::Nothing, 0, 0));
        assert_eq!(step(&mut s, MenuKey::End), (Acted::Changed, 3, 1));
        assert_eq!(step(&mut s, MenuKey::End), (Acted::Nothing, 3, 0));
    }

    /// A step that comes back to the row it left changes nothing but
    /// still sounds: a one-row list's arrows and pages. A page on a longer
    /// list never laps back onto its row: on three rows, a page from row
    /// 1 stops at the last row (a whole lap of 18 would have stayed on
    /// row 1), and on a page's 18 rows a page from the first row stops at
    /// the last and the next wraps to the first; one `scratch` each.
    // Source: SF-016
    #[test]
    fn a_step_back_onto_the_same_row_still_sounds() {
        use super::PAGE_STEP;
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(folder("a", 1));
        for k in [
            MenuKey::Down,
            MenuKey::Up,
            MenuKey::PageDown,
            MenuKey::PageUp,
        ] {
            assert_eq!(step(&mut s, k), (Acted::Nothing, 0, 1), "{k:?}");
        }
        // Three rows, where 18 is whole laps.
        s.set_entries(folder("b", 3));
        assert_eq!(PAGE_STEP % 3, 0);
        assert!(s.move_to(1));
        assert_eq!(step(&mut s, MenuKey::PageDown), (Acted::Changed, 2, 1));
        assert_eq!(step(&mut s, MenuKey::PageDown), (Acted::Changed, 0, 1));
        assert!(s.move_to(1));
        assert_eq!(step(&mut s, MenuKey::PageUp), (Acted::Changed, 0, 1));
        assert_eq!(step(&mut s, MenuKey::PageUp), (Acted::Changed, 2, 1));
        // A page's rows: 0, then the last row, then 0 again.
        s.set_entries(folder("c", PAGE_STEP));
        assert_eq!(s.cursor(), 0);
        assert_eq!(
            step(&mut s, MenuKey::PageDown),
            (Acted::Changed, PAGE_STEP - 1, 1)
        );
        assert_eq!(step(&mut s, MenuKey::PageDown), (Acted::Changed, 0, 1));
        assert_eq!(
            step(&mut s, MenuKey::PageUp),
            (Acted::Changed, PAGE_STEP - 1, 1)
        );
        assert_eq!(step(&mut s, MenuKey::PageUp), (Acted::Changed, 0, 1));
    }

    /// Inside a list longer than a page, a page step moves exactly
    /// `PAGE_STEP` rows: on 40 rows Page Down goes 0, 18, 36, then stops
    /// at 39 and wraps to 0; Page Up goes 0, 39, 21, 3, then stops at 0;
    /// one `scratch` each.
    #[test]
    fn a_page_inside_a_long_list_moves_a_page_of_rows() {
        use super::PAGE_STEP;
        assert_eq!(PAGE_STEP, 18);
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(folder("a", 40));
        assert_eq!(s.cursor(), 0);
        for to in [18, 36, 39, 0] {
            assert_eq!(
                step(&mut s, MenuKey::PageDown),
                (Acted::Changed, to, 1),
                "down to {to}"
            );
        }
        for to in [39, 21, 3, 0] {
            assert_eq!(
                step(&mut s, MenuKey::PageUp),
                (Acted::Changed, to, 1),
                "up to {to}"
            );
        }
    }

    /// A query whose results become empty lists nothing: no key steps or
    /// sounds, and a skin's window has no row and no cursor.
    // Source: SF-016
    #[test]
    fn an_empty_list_takes_no_step() {
        let mut s = screen();
        assert!(s.move_to(1));
        assert_eq!(s.input(key(MenuKey::Tab)), Acted::Focus(true));
        assert_eq!(s.input(MenuInput::Text("zz".to_owned())), Acted::Search);
        s.set_entries(Vec::new());
        assert_eq!(s.input(key(MenuKey::Enter)), Acted::Focus(false));
        assert_eq!(s.selectable(), 0);
        for k in [
            MenuKey::Up,
            MenuKey::Down,
            MenuKey::PageUp,
            MenuKey::PageDown,
            MenuKey::Home,
            MenuKey::End,
        ] {
            assert_eq!(step(&mut s, k), (Acted::Nothing, 0, 0), "{k:?}");
        }
        assert_eq!(s.ring_to(true, 1), None);
        let v = s.view(3, 3, false);
        assert_eq!((v.rows.len(), v.cursor), (0, None));
    }

    /// A skin's window has exactly the rows asked for around the cursor,
    /// on the list's ring: a short list repeats, the row above the first is
    /// the last and the row below the last the first, an inner window runs
    /// in order, and the window is capped at `MAX_VISIBLE_ROWS`.
    // Source: SF-016
    #[test]
    fn the_skin_window_runs_around_the_ring() {
        use skin_model::MAX_VISIBLE_ROWS;
        let indices = |s: &SelectScreen, before, after| {
            let v = s.view(before, after, false);
            let at = v.cursor;
            (
                v.rows.iter().map(|r| r.index.unwrap()).collect::<Vec<_>>(),
                at,
            )
        };
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(folder("a", 2));
        assert!(s.move_to(1));
        assert_eq!(indices(&s, 3, 3), (vec![0, 1, 0, 1, 0, 1, 0], Some(3)));
        let v = s.view(3, 3, false);
        assert_eq!(
            view_keys(&v),
            [
                "a00.bms", "a01.bms", "a00.bms", "a01.bms", "a00.bms", "a01.bms", "a00.bms"
            ]
        );
        s.set_entries(folder("b", 10));
        for (at, want) in [
            (0, vec![7, 8, 9, 0, 1, 2, 3]),
            (5, vec![2, 3, 4, 5, 6, 7, 8]),
            (9, vec![6, 7, 8, 9, 0, 1, 2]),
        ] {
            s.move_to(at);
            assert_eq!(s.cursor(), at);
            assert_eq!(indices(&s, 3, 3), (want, Some(3)), "cursor {at}");
        }
        let (rows, at) = indices(&s, 100, 100);
        assert_eq!(
            (rows.len(), at),
            (MAX_VISIBLE_ROWS, Some(MAX_VISIBLE_ROWS - 1))
        );
        assert_eq!(rows[MAX_VISIBLE_ROWS - 1], 9);
        assert_eq!(rows[MAX_VISIBLE_ROWS - 2], 8);
        assert_eq!(rows[0], u32::try_from((9 + 640 - 63) % 10).unwrap());
    }

    /// A skin's update carries the ring: its window repeats a short list
    /// around the cursor at the center slot; a wrap restarts `change`, a
    /// step back onto the same row does not; a populated query whose
    /// results become empty gives no row and no cursor; and while the list
    /// is cut at its bound, every update's strip says so, under a notice,
    /// through moves and wraps.
    // Source: SF-016
    #[test]
    fn the_feed_carries_the_ring_its_change_and_the_cut() {
        use crate::selection_skin::SkinFeed;
        use bms_model::TimeUs;
        let mut feed = SkinFeed::default();
        feed.window = Some((3, 7));
        feed.enter(TimeUs(5));
        let mut update = |s: &SelectScreen, now| feed.update(s, s.page(""), TimeUs(now));
        let index = |u: &crate::selection_skin::SelectionUpdate| -> Vec<u32> {
            u.view.rows.iter().map(|r| r.index.unwrap()).collect()
        };
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(folder("a", 3));
        let u = update(&s, 10);
        assert_eq!(
            (index(&u), u.view.cursor),
            (vec![0, 1, 2, 0, 1, 2, 0], Some(3))
        );
        assert_eq!(u.events.changed, TimeUs(5));
        assert_eq!(u.strip.cut, None);
        // Up at the first row wraps to the last: the cursor's row changed.
        assert_eq!(s.input(key(MenuKey::Up)), Acted::Changed);
        let u = update(&s, 20);
        assert_eq!(index(&u), [2, 0, 1, 2, 0, 1, 2]);
        assert_eq!(u.events.changed, TimeUs(20));
        // A one-row list: Down comes back to the row; `change` stays.
        s.set_entries(folder("b", 1));
        let u = update(&s, 30);
        assert_eq!(index(&u), [0; 7]);
        assert_eq!(u.events.changed, TimeUs(30));
        assert_eq!(s.input(key(MenuKey::Down)), Acted::Nothing);
        assert_eq!(update(&s, 40).events.changed, TimeUs(30));
        // Past the bound: the cut line, under a notice, kept through a
        // wrap and a step.
        let charts = (0..=super::LIMIT)
            .map(|i| entry(&format!(r"C:\charts\{i}.bms"), "t"))
            .collect();
        s.set_top(
            library::Level {
                charts,
                ..library::Level::default()
            },
            5_001,
        );
        let cut = crate::ui_text::Message::ListCut {
            limit: super::LIMIT,
        }
        .text();
        assert!(cut.contains("5000"), "{cut}");
        let u = update(&s, 50);
        assert_eq!(u.strip.cut.as_deref(), Some(cut.as_str()));
        s.set_notice(Some("refused".to_owned()));
        assert_eq!(s.input(key(MenuKey::Up)), Acted::Changed);
        assert_eq!(s.cursor(), super::LIMIT);
        let u = update(&s, 60);
        assert_eq!(u.strip.notice.as_deref(), Some("refused"));
        let lines: Vec<String> = u.strip.page().lines.into_iter().map(|l| l.text).collect();
        assert_eq!(lines, ["refused".to_owned(), cut.clone()]);
        assert_eq!(s.input(key(MenuKey::Down)), Acted::Changed);
        assert_eq!(s.input(key(MenuKey::Down)), Acted::Changed);
        let u = update(&s, 70);
        assert_eq!(s.cursor(), 1);
        assert_eq!(u.strip.cut.as_deref(), Some(cut.as_str()));
        // A populated query whose results become empty.
        assert_eq!(s.input(key(MenuKey::Tab)), Acted::Focus(true));
        assert_eq!(s.input(MenuInput::Text("zz".to_owned())), Acted::Search);
        s.set_entries(folder("c", 2));
        let u = update(&s, 80);
        assert_eq!(index(&u), [1, 0, 1, 0, 1, 0, 1]);
        assert_eq!(u.strip.cut, None);
        s.set_entries(Vec::new());
        let u = update(&s, 90);
        assert_eq!((u.view.rows.len(), u.view.cursor), (0, None));
    }

    /// The built-in page's cursor runs around the ring too, but its page
    /// lists each row once: Up at the first row puts the cursor on the
    /// last, and no line repeats.
    // Source: SF-016
    #[test]
    fn the_built_in_page_wraps_its_cursor_without_repeating_lines() {
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(folder("a", 3));
        assert_eq!(s.input(key(MenuKey::Up)), Acted::Changed);
        assert_eq!(s.cursor(), 2);
        let page = s.page("");
        for name in ["a00", "a01", "a02"] {
            let lines = page.lines.iter().filter(|l| l.text.contains(name)).count();
            assert_eq!(lines, 1, "{name}");
        }
        let cursor: Vec<&str> = page
            .lines
            .iter()
            .filter(|l| l.style == LineStyle::Cursor)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(cursor.len(), 1);
        assert!(cursor[0].contains("a02"), "{cursor:?}");
    }

    /// The page drawn from the view is the page the list draws: headings, the
    /// cursor's row, and each chart's lamp, best EX, level, title, subtitle
    /// and artist under the chosen preset. A field present but empty shows as
    /// an absent one: `-` for the level, no subtitle or artist, and the file
    /// name for the title.
    #[test]
    fn the_page_is_drawn_from_the_view() {
        use eval::ComboLamp;
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        let mut a = entry(r"C:\charts\x\1.bms", "あ");
        a.sha256 = [1; 32];
        a.header.playlevel = Some("12".to_owned());
        a.header.subtitle = Some("[A]".to_owned());
        a.header.artist = Some("art".to_owned());
        let mut b = entry(r"C:\charts\x\2.bms", "い");
        b.sha256 = [2; 32];
        let mut c = entry(r"C:\charts\y\3.bms", "う");
        c.sha256 = [3; 32];
        c.header.title = None;
        // Present but empty: no level, no subtitle, no artist, the file name.
        let mut d = entry(r"C:\charts\y\4.bms", "");
        d.sha256 = [4; 32];
        d.header.playlevel = Some(String::new());
        d.header.subtitle = Some(String::new());
        d.header.artist = Some(String::new());
        s.set_entries(vec![a, b, c, d]);
        let mut preset = rules::tapestry();
        preset.gauges[0].id = "easy".to_owned();
        let easy = 0;
        let best = |ex, bp, cleared: Vec<u8>, combo_lamp| library::Score {
            assist: None,
            plays: 4,
            clears: 0,
            best: Some(library::Best {
                ex,
                bp,
                cleared,
                combo_lamp,
                ..Default::default()
            }),
        };
        s.set_bests_preset(Some(preset));
        s.set_bests(
            bms_model::LnMode::Ln,
            std::collections::HashMap::from([
                ([1; 32], best(1234, 5, vec![1 << easy], ComboLamp::None)),
                ([2; 32], best(99, 0, Vec::new(), ComboLamp::FullCombo)),
                ([3; 32], best(8, 0, Vec::new(), ComboLamp::Max)),
                ([4; 32], best(7, 0, Vec::new(), ComboLamp::Perfect)),
            ]),
        );
        s.input(key(MenuKey::Down));
        let page = s.page("");
        let lines: Vec<(&str, LineStyle)> = page.lines[3..9]
            .iter()
            .map(|l| (l.text.as_str(), l.style))
            .collect();
        assert_eq!(
            lines,
            [
                ("▼ x", LineStyle::Folder),
                ("    EASY         1234 ☆12  あ [A]  / art", LineStyle::Chart),
                ("    FC             99 ☆-   い", LineStyle::Cursor),
                ("▼ y", LineStyle::Folder),
                ("    MAX             8 ☆-   3.bms", LineStyle::Chart),
                ("    PERFECT         7 ☆-   4.bms", LineStyle::Chart),
            ]
        );
    }

    /// A preset switch drops the scores read under the one before, so none
    /// shows under the new preset until its own are read: a read that then
    /// fails leaves the list unplayed, never the old preset's lamps.
    #[test]
    fn a_preset_switch_drops_the_old_presets_scores() {
        use skin_model::RowScore;
        let mut s = SelectScreen::new(Vec::new());
        let mut e = entry(r"C:\charts\x\1.bms", "a");
        e.sha256 = [1; 32];
        s.set_entries(vec![e]);
        s.set_bests_preset(Some(rules::tapestry()));
        s.set_bests(
            bms_model::LnMode::Ln,
            std::collections::HashMap::from([(
                [1; 32],
                library::Score {
                    assist: None,
                    plays: 2,
                    clears: 0,
                    best: None,
                },
            )]),
        );
        assert_eq!(
            s.view(1, 1, true).rows[1].score,
            RowScore::NoBest { plays: 2 }
        );
        s.set_bests_preset(Some(rules::lr2_style()));
        assert_eq!(s.view(1, 1, true).rows[1].score, RowScore::Unplayed);
    }

    #[test]
    fn each_chart_shows_the_bests_of_its_mode_in_effect() {
        use bms_model::{ChartSummary, LnMode, Tempo, TimeUs};
        use skin_model::RowScore;
        let tempo = Tempo::from_units(120 * Tempo::UNITS_PER_BPM).unwrap();
        let mut chosen = entry(r"C:\charts\x\1.bms", "a");
        chosen.sha256 = [1; 32];
        let mut declared = entry(r"C:\charts\x\2.bms", "b");
        declared.sha256 = [2; 32];
        declared.ln_mode = Some(LnMode::Hcn);
        let mut taps = entry(r"C:\charts\x\3.bms", "c");
        taps.sha256 = [3; 32];
        taps.summary = Some(ChartSummary {
            taps: 4,
            longs: 0,
            mines: 0,
            length: TimeUs(1),
            last_note_end: TimeUs(1),
            tempo_start: tempo,
            tempo_min: tempo,
            tempo_max: tempo,
        });
        let mut s = SelectScreen::new(Vec::new());
        s.set_entries(vec![chosen, declared, taps]);
        s.set_bests_preset(Some(rules::tapestry()));
        let score = |plays| library::Score {
            assist: None,
            plays,
            clears: 0,
            best: None,
        };
        for (mode, plays) in [(LnMode::Ln, 1), (LnMode::Cn, 2), (LnMode::Hcn, 3)] {
            s.set_bests(
                mode,
                std::collections::HashMap::from([
                    ([1; 32], score(plays)),
                    ([2; 32], score(10 + plays)),
                    ([3; 32], score(20 + plays)),
                ]),
            );
        }
        let scores = |s: &mut SelectScreen| {
            let mut shown = Vec::new();
            for _ in 0..3 {
                shown.push(s.view(0, 0, false).rows[0].score);
                s.input(key(MenuKey::Down));
            }
            shown
        };
        let no_best = |plays| RowScore::NoBest { plays };
        assert_eq!(scores(&mut s), [no_best(1), no_best(13), no_best(21)]);
        s.set_ln_mode(LnMode::Cn);
        assert_eq!(scores(&mut s), [no_best(2), no_best(13), no_best(21)]);
        assert_eq!(s.view(0, 0, true).selected.unwrap().clears, 0);
    }

    /// A row's difficulty is the one the library stores when it is 1 to
    /// 5, none for 0, whatever `#DIFFICULTY` text the entry holds.
    #[test]
    fn a_difficulty_is_the_librarys_from_one_to_five() {
        for (stored, want) in [(1, Some(1)), (5, Some(5)), (0, None)] {
            let mut e = entry(r"C:\charts\x\1.bms", "a");
            e.header.difficulty = Some("4".to_owned());
            e.difficulty = stored;
            let mut s = SelectScreen::new(Vec::new());
            s.set_entries(vec![e]);
            let v = s.view(1, 1, true);
            assert_eq!(v.rows[1].difficulty, want, "{stored}");
            assert_eq!(v.selected.unwrap().labels.difficulty, want, "{stored}");
        }
    }

    /// A chart that declares no `#DIFFICULTY` shows the difficulty the
    /// library scan inferred for it: a subtitle naming the third step
    /// gives 3 on its row and as the selected chart.
    #[test]
    fn an_undeclared_difficulty_shows_the_scans_inference() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.bms"),
            "#TITLE Song\n#SUBTITLE [HYPER]\n#BPM 120\n#00111:01\n#00118:01\n",
        )
        .unwrap();
        let e = scanned(dir.path());
        assert_eq!(e.header.difficulty, None);
        let mut s = SelectScreen::new(Vec::new());
        s.set_entries(vec![e]);
        let v = s.view(1, 1, true);
        assert_eq!(v.rows[1].difficulty, Some(3));
        assert_eq!(v.selected.unwrap().labels.difficulty, Some(3));
    }

    /// A chart that does not draw has a largest EX score: its judged notes at
    /// the preset's largest EX weight. One that draws has none, even when its
    /// best, from another draw, is past what its summary allows; so has one
    /// without a summary or a preset.
    /// The selected chart carries its key's clear count, best max combo
    /// and best EX play under the chosen preset, value for value, and the
    /// point score takes that play's own max combo, 4, not the best max
    /// combo 9 another play reached; without a preset nothing of it.
    #[test]
    fn the_selected_chart_carries_its_best_play() {
        let mut e = entry(r"C:\charts\x\1.bms", "a");
        e.sha256 = [1; 32];
        let score = library::Score {
            assist: None,
            plays: 5,
            clears: 2,
            best: Some(library::Best {
                ex: 10,
                bp: 1,
                max_combo: 9,
                cleared: vec![1],
                combo_lamp: eval::ComboLamp::None,
                play: library::Breakdown {
                    body_sha256: [7; 32],
                    notes: 7,
                    ex: 10,
                    bp: 1,
                    max_combo: 4,
                    counts: [4, 2, 0, 1, 0],
                    early: [1, 2, 0, 0, 0],
                    late: [3, 0, 0, 1, 0],
                    empty_poor: 2,
                    empty_poor_early: 1,
                    empty_poor_late: 1,
                },
            }),
        };
        let selected = |preset: Option<rules::RulePreset>| {
            let mut s = SelectScreen::new(Vec::new());
            s.set_entries(vec![e.clone()]);
            s.set_bests_preset(preset);
            s.set_bests(
                bms_model::LnMode::Ln,
                std::collections::HashMap::from([([1; 32], score.clone())]),
            );
            s.view(0, 0, true).selected.unwrap()
        };
        let c = selected(Some(rules::tapestry()));
        assert_eq!(c.clears, 2);
        let b = c.best.unwrap();
        assert_eq!((b.max_combo, b.play.notes), (9, 7));
        let t = &b.play.tally;
        assert_eq!((t.ex_score, t.bp, t.max_combo, t.combo), (10, 1, 4, 0));
        assert_eq!(
            [
                t.counts.perfect,
                t.counts.great,
                t.counts.good,
                t.counts.bad,
                t.counts.poor
            ],
            [4, 2, 0, 1, 0]
        );
        assert_eq!(
            [t.early.perfect, t.early.great, t.late.perfect, t.late.bad],
            [1, 2, 3, 1]
        );
        assert_eq!(
            (t.empty_poor, t.empty_poor_early, t.empty_poor_late),
            (2, 1, 1)
        );
        assert_eq!(b.play.point(), 142_856);
        let none = selected(None);
        assert_eq!((none.clears, none.best), (0, None));
    }

    #[test]
    fn the_largest_ex_needs_one_draw_a_summary_and_a_preset() {
        use bms_model::{ChartSummary, Tempo, TimeUs};
        let tempo = Tempo::from_units(120 * Tempo::UNITS_PER_BPM).unwrap();
        let summary = ChartSummary {
            taps: 10,
            longs: 5,
            mines: 3,
            length: TimeUs(1),
            last_note_end: TimeUs(1),
            tempo_start: tempo,
            tempo_min: tempo,
            tempo_max: tempo,
        };
        let mut e = entry(r"C:\charts\x\1.bms", "a");
        e.summary = Some(summary);
        e.sha256 = [1; 32];
        let max = |e: &ChartEntry, preset: Option<rules::RulePreset>| {
            let mut s = SelectScreen::new(Vec::new());
            s.set_entries(vec![e.clone()]);
            s.set_bests_preset(preset);
            s.set_bests(
                bms_model::LnMode::Ln,
                std::collections::HashMap::from([(
                    [1; 32],
                    library::Score {
                        assist: None,
                        plays: 1,
                        clears: 0,
                        best: Some(library::Best {
                            ex: 40,
                            bp: 0,
                            cleared: Vec::new(),
                            combo_lamp: eval::ComboLamp::None,
                            ..Default::default()
                        }),
                    },
                )]),
            );
            s.view(0, 0, true).selected.unwrap().max_ex
        };
        assert_eq!(max(&e, Some(rules::tapestry())), Some(30));
        let mut charge = SelectScreen::new(Vec::new());
        charge.set_entries(vec![e.clone()]);
        charge.set_bests_preset(Some(rules::tapestry()));
        charge.set_ln_mode(bms_model::LnMode::Cn);
        assert_eq!(charge.view(0, 0, true).selected.unwrap().max_ex, Some(40));
        let mut declared = e.clone();
        declared.ln_mode = Some(bms_model::LnMode::Ln);
        charge.set_entries(vec![declared]);
        assert_eq!(charge.view(0, 0, true).selected.unwrap().max_ex, Some(30));
        // The native selection data keeps an unplayed chart's largest EX
        // score, which tapestry's own screens show.
        let mut unplayed = SelectScreen::new(Vec::new());
        unplayed.set_entries(vec![e.clone()]);
        unplayed.set_bests_preset(Some(rules::tapestry()));
        let selected = unplayed.view(0, 0, true).selected.unwrap();
        assert_eq!(
            (selected.max_ex, selected.score),
            (Some(30), skin_model::RowScore::Unplayed)
        );
        let mut heavier = rules::tapestry();
        heavier.score.ex.great = 4;
        assert_eq!(max(&e, Some(heavier)), Some(60));
        // The evaluator's EX score saturates at `u32::MAX`, and so does this.
        let mut huge = rules::tapestry();
        huge.score.ex.perfect = 3_000_000_000;
        let mut two = e.clone();
        two.summary = Some(ChartSummary {
            taps: 2,
            longs: 0,
            ..summary
        });
        assert_eq!(max(&two, Some(huge)), Some(u64::from(u32::MAX)));
        assert_eq!(max(&e, None), None);
        let mut random = e.clone();
        random.random = true;
        assert_eq!(max(&random, Some(rules::tapestry())), None);
        let mut refused = e;
        refused.summary = None;
        assert_eq!(max(&refused, Some(rules::tapestry())), None);
    }

    /// Without headings the window holds the selectable rows alone, the
    /// rows asked for above and below the cursor counted among them around
    /// the list's ring; with headings it is the built-in page's window.
    #[test]
    fn a_view_without_headings_counts_selectable_rows() {
        use skin_model::{MAX_VISIBLE_ROWS, Ratio, RowKind};
        // A hundred charts in ten folders: `MAX_VISIBLE_ROWS` rows, the
        // cursor's last, none a heading, the position exact over the
        // hundred.
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
        s.set_entries(names.iter().flat_map(|f| folder(f, 10)).collect());
        let window = |s: &SelectScreen| {
            let v = s.view(100, 100, false);
            assert_eq!(v.rows.len(), MAX_VISIBLE_ROWS);
            assert!(v.rows.iter().all(|r| r.kind == RowKind::Chart));
            (v.cursor, v.position, view_keys(&v))
        };
        let last = Some(MAX_VISIBLE_ROWS - 1);
        let (cursor, position, keys) = window(&s);
        assert_eq!((cursor, position), (last, Ratio::new(0, 99)));
        assert_eq!(keys.first().map(String::as_str), Some("d07.bms"));
        assert_eq!(keys.last().map(String::as_str), Some("a00.bms"));
        for _ in 0..45 {
            s.input(key(MenuKey::Down));
        }
        let (cursor, position, keys) = window(&s);
        assert_eq!((cursor, position), (last, Ratio::new(45, 99)));
        assert_eq!(keys.first().map(String::as_str), Some("i02.bms"));
        assert_eq!(keys.last().map(String::as_str), Some("e05.bms"));
        s.input(key(MenuKey::End));
        let (cursor, position, keys) = window(&s);
        assert_eq!((cursor, position), (last, Ratio::new(99, 99)));
        assert_eq!(keys.last().map(String::as_str), Some("j09.bms"));
        assert_eq!(keys.first().map(String::as_str), Some("d06.bms"));

        let mut s = screen();
        let v = s.view(1, 1, false);
        assert_eq!(view_keys(&v), ["3.bms", "1.bms", "2.bms"]);
        assert_eq!(v.cursor, Some(1));
        s.input(key(MenuKey::Down));
        s.input(key(MenuKey::Down));
        let v = s.view(1, 0, false);
        assert_eq!(view_keys(&v), ["2.bms", "3.bms"]);
        assert_eq!(v.cursor, Some(1));
        let v = s.view(1, 0, true);
        assert_eq!(view_keys(&v), [r"heading C:\charts\b", "3.bms"]);
        assert_eq!(v.cursor, Some(1));
        let v = s.view(2, 2, false);
        assert_eq!(
            (view_keys(&v), v.cursor),
            (
                ["1.bms", "2.bms", "3.bms", "1.bms", "2.bms"]
                    .map(str::to_owned)
                    .to_vec(),
                Some(2)
            )
        );
    }

    /// A skin's view names each row by its selectable index, the built-in
    /// page's by none; the pointer reads the row kinds, moves the cursor
    /// as a key does and sees the IME composing.
    #[test]
    fn rows_carry_their_selectable_index_for_the_pointer() {
        use skin_model::RowRefKind;
        let mut s = screen();
        s.input(key(MenuKey::Down));
        let v = s.view(1, 1, false);
        let index: Vec<Option<u32>> = v.rows.iter().map(|r| r.index).collect();
        assert_eq!(index, [Some(0), Some(1), Some(2)]);
        assert!(s.view(10, 10, true).rows.iter().all(|r| r.index.is_none()));
        assert_eq!(s.selectable(), 3);
        assert_eq!(s.row_kind_at(2), Some(RowRefKind::Chart));
        assert_eq!(s.row_kind_at(3), None);
        assert!(s.move_to(2));
        assert_eq!(s.cursor(), 2);
        assert!(!s.move_to(2));
        assert!(!s.move_to(3));
        assert!(!s.composing());
        s.input(key(MenuKey::Tab));
        s.input(MenuInput::Preedit("か".to_owned()));
        assert!(s.composing());
        // A pointer entry reaching the screen does nothing, focused or not.
        assert_eq!(s.input(press(skin_model::Button::Left, 3)), Acted::Nothing);
    }

    /// A chart row carries its level as a skin draws it, `#PLAYLEVEL` read
    /// as an integer token (0 when it reads none), its summary's long notes
    /// and mines, unknown without a summary, and whether it draws; the
    /// chart under the cursor carries the same level.
    #[test]
    fn a_chart_row_carries_its_level_value_features_and_random() {
        use bms_model::{ChartSummary, Tempo, TimeUs};
        use skin_model::RowFeatures;
        let tempo = Tempo::from_units(120 * Tempo::UNITS_PER_BPM).unwrap();
        let summary = |longs, mines| ChartSummary {
            taps: 1,
            longs,
            mines,
            length: TimeUs(1),
            last_note_end: TimeUs(1),
            tempo_start: tempo,
            tempo_min: tempo,
            tempo_max: tempo,
        };
        let chart = |i: usize, level: Option<&str>, sum: Option<ChartSummary>, random| {
            let mut e = entry(&format!(r"C:\charts\a\{i}.bms"), "t");
            e.header.playlevel = level.map(str::to_owned);
            e.summary = sum;
            e.random = random;
            e
        };
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(vec![
            chart(0, Some("12"), Some(summary(1, 0)), false),
            chart(1, Some("+7"), Some(summary(0, 2)), true),
            chart(2, Some(" 7"), Some(summary(3, 4)), false),
            chart(3, Some("12+"), None, true),
            chart(4, None, Some(summary(0, 0)), false),
            chart(5, Some("-3"), None, false),
            chart(6, Some("2147483648"), None, false),
            chart(7, Some("１２"), None, false),
        ]);
        let v = s.view(0, 7, false);
        let read: Vec<_> = v
            .rows
            .iter()
            .map(|r| (r.level_value, r.features, r.random))
            .collect();
        let f = |long_notes, mines| {
            Some(RowFeatures {
                long_notes,
                mines,
                ln_mode: bms_model::LnMode::Ln,
            })
        };
        assert_eq!(
            read,
            [
                (12, f(true, false), false),
                (7, f(false, true), true),
                (0, f(true, true), false),
                (0, None, true),
                (0, f(false, false), false),
                (-3, None, false),
                (0, None, false),
                (0, None, false),
            ]
        );
        assert_eq!(v.selected.unwrap().labels.level_value, 12);
        s.input(key(MenuKey::Down));
        let v = s.view(0, 0, false);
        assert_eq!(v.selected.unwrap().labels.level_value, 7);
    }

    #[test]
    fn rows_carry_the_ln_mode_in_effect_and_the_view_the_players() {
        use bms_model::{ChartSummary, LnMode, Tempo, TimeUs};
        let tempo = Tempo::from_units(120 * Tempo::UNITS_PER_BPM).unwrap();
        let summary = |longs| ChartSummary {
            taps: 1,
            longs,
            mines: 0,
            length: TimeUs(1),
            last_note_end: TimeUs(1),
            tempo_start: tempo,
            tempo_min: tempo,
            tempo_max: tempo,
        };
        let chart = |i: usize, longs, declared| {
            let mut e = entry(&format!(r"C:\charts\a\{i}.bms"), "t");
            e.summary = Some(summary(longs));
            e.ln_mode = declared;
            e
        };
        let mut s = SelectScreen::new(vec![PathBuf::from(r"C:\charts")]);
        s.set_entries(vec![
            chart(0, 1, None),
            chart(1, 1, Some(LnMode::Hcn)),
            chart(2, 0, Some(LnMode::Hcn)),
        ]);
        s.set_ln_mode(LnMode::Cn);
        let v = s.view(0, 2, false);
        let modes: Vec<_> = v
            .rows
            .iter()
            .map(|r| r.features.map(|f| f.ln_mode))
            .collect();
        assert_eq!(
            modes,
            [Some(LnMode::Cn), Some(LnMode::Hcn), Some(LnMode::Ln)]
        );
        assert_eq!(v.ln_mode, LnMode::Cn);
    }

    /// The labels a skin draws are the player's own strings in its
    /// language: the "all charts" name and the results' name, without the
    /// query.
    #[test]
    fn the_skin_labels_are_the_players_strings() {
        let l = super::labels(game::ScoreTarget::Max);
        assert_eq!(l.all_charts, "全譜面");
        assert_eq!(l.search_results, "検索結果");
    }

    /// The target names are the chosen target's and the ten before and
    /// after it, nearest first, wrapping around the list both ways from
    /// its first and its last target (design.md "Personal Bests",
    /// Target).
    #[test]
    fn the_target_names_wrap_around_the_list() {
        let names = |t: game::ScoreTarget| {
            let l = super::labels(t).targets;
            (l.chosen, l.before.to_vec(), l.after.to_vec())
        };
        let s = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        // The first: one before is the last, and ten after is MAX.
        assert_eq!(
            names(game::ScoreTarget::AMinus),
            (
                "RANK A-".to_owned(),
                s(&[
                    "NEXT RANK",
                    "MAX",
                    "RANK MAX-",
                    "RANK AAA+",
                    "RANK AAA",
                    "RANK AAA-",
                    "RANK AA+",
                    "RANK AA",
                    "RANK AA-",
                    "RANK A+",
                ]),
                s(&[
                    "RANK A",
                    "RANK A+",
                    "RANK AA-",
                    "RANK AA",
                    "RANK AA+",
                    "RANK AAA-",
                    "RANK AAA",
                    "RANK AAA+",
                    "RANK MAX-",
                    "MAX",
                ]),
            )
        );
        // The last: one after is the first, and ten before is RANK A+.
        assert_eq!(
            names(game::ScoreTarget::Next),
            (
                "NEXT RANK".to_owned(),
                s(&[
                    "MAX",
                    "RANK MAX-",
                    "RANK AAA+",
                    "RANK AAA",
                    "RANK AAA-",
                    "RANK AA+",
                    "RANK AA",
                    "RANK AA-",
                    "RANK A+",
                    "RANK A",
                ]),
                s(&[
                    "RANK A-",
                    "RANK A",
                    "RANK A+",
                    "RANK AA-",
                    "RANK AA",
                    "RANK AA+",
                    "RANK AAA-",
                    "RANK AAA",
                    "RANK AAA+",
                    "RANK MAX-",
                ]),
            )
        );
    }
}
