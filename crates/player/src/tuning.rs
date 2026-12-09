//! The settings keys' values while the game runs (design.md "Input"): the
//! window thread steps them on F3 to F8, the adjustments' driver reads the
//! display offset at each drain, and the game thread forwards the volumes
//! to the audio thread, takes the input offset into the next play and writes
//! the files when a play ends. The values are read lock-free; nothing here
//! allocates.
//!
//! Tuning acceptance (design.md "Play Lifecycle", tuning while loading) is
//! kept under the step lock beside the values: the window side's revision,
//! its last activity, the settings keys that are down with how each came
//! to be ([`HoldClass`]), an overflow of that set, whether the window has
//! focus with its focus losses, and whether acceptance is open or closed
//! until a candidate generation's recording opens. Every change of them is
//! written, under the lock, into the window side's section of the activity
//! record ([`input::ActivityRecord`]); the input thread's adjustment tap
//! writes the tuning controls it sees (START, SELECT, F1, F2) into the
//! input side's. A copy of the values with the record read as one
//! snapshot ([`LiveTuning::snapshot`]) is what the loading state and the
//! opening read.

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bms_model::TimeUs;
use game::{
    AcceptanceRevision, Adjust, Chain, Channel, DataRoot, DeviceSettings, MAX_VOLUME_PERCENT,
    Settings, Tuning, TuningSnapshot, Volume, save_settings,
};
use input::{ActivityRecord, Ingress, SectionValue};

/// The settings keys the window side holds at most: one entry per bound
/// settings key.
pub const MAX_HELD: usize = Adjust::ALL.len();

/// How a settings key that is down came to be: what its repeats and its
/// release do, and whether it holds the loading state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldClass {
    /// Pressed at or after the loading state began, focused, while
    /// acceptance was open: its repeats step, its release counts.
    Fresh,
    /// Down when the loading state began: it holds the loading state until
    /// released, steps nothing, and its release counts.
    PreLoading,
    /// Down when focus was lost: its release may never come, so it holds
    /// nothing, and its repeats and release do nothing.
    FocusDisarmed,
    /// Pressed while acceptance was closed: it holds nothing, and its
    /// repeats and release do nothing.
    GapDiscarded,
}

impl HoldClass {
    /// Whether a key of this class holds the loading state and the
    /// opening.
    const fn blocks(self) -> bool {
        matches!(self, Self::Fresh | Self::PreLoading)
    }
}

/// What a settings key did, as the window saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEvent {
    /// It went down.
    Press,
    /// The keyboard repeated it while down.
    Repeat,
    /// It went up.
    Release,
}

/// Whether tuning acceptance takes presses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acceptance {
    /// Presses act.
    Open,
    /// Presses act on nothing until candidate generation `reopen_at`'s
    /// recording opens, or acceptance is reopened.
    Closed {
        /// The generation whose opening reopens it.
        reopen_at: u32,
    },
}

/// The window side's acceptance state, under the step lock.
#[derive(Debug)]
struct Window {
    /// Moves with every accepted press, accepted repeat, release of a key
    /// that holds, value change, overflow and focus change.
    revision: u64,
    /// The latest activity's time stamp, the largest seen.
    last: Option<TimeUs>,
    /// The settings keys that are down, one entry each.
    held: [Option<(Adjust, HoldClass)>; MAX_HELD],
    /// How many entries `held` takes: the bound settings keys.
    capacity: usize,
    /// A press did not fit `held`: it holds until focus loss clears it.
    overflow: bool,
    acceptance: Acceptance,
    /// When the current loading state began: a press before it is
    /// [`HoldClass::PreLoading`].
    epoch_start: TimeUs,
    focused: bool,
    /// Focus losses so far: the generation an opening accepts.
    focus_losses: u64,
    /// Focus was lost since acceptance last reopened.
    lost_since_reopen: bool,
}

impl Window {
    const fn new() -> Self {
        Self {
            revision: 0,
            last: None,
            held: [None; MAX_HELD],
            capacity: MAX_HELD,
            overflow: false,
            acceptance: Acceptance::Open,
            epoch_start: TimeUs(i64::MIN),
            focused: true,
            focus_losses: 0,
            lost_since_reopen: false,
        }
    }

    /// What the window side's section of the activity record holds.
    fn section(&self) -> SectionValue {
        SectionValue {
            revision: self.revision,
            last: self.last,
            held: self.blocking(),
            overflow: self.overflow,
            unfocused: !self.focused,
            focus_losses: self.focus_losses,
        }
    }

    /// The revision moves; the last activity moves to `at` if later.
    fn bump(&mut self, at: Option<TimeUs>) {
        self.revision = self.revision.wrapping_add(1);
        if let Some(at) = at {
            self.last = Some(self.last.map_or(at, |l| TimeUs(l.0.max(at.0))));
        }
    }

    /// A closed acceptance whose candidate's recording opened (`opened`,
    /// the input side's generation) is open: the input thread opened it
    /// without the step lock.
    fn normalize(&mut self, opened: u32) {
        if let Acceptance::Closed { reopen_at } = self.acceptance
            && opened >= reopen_at
        {
            self.acceptance = Acceptance::Open;
            self.lost_since_reopen = false;
        }
    }

    /// `a`'s entry, if it is down.
    fn entry(&mut self, a: Adjust) -> Option<&mut (Adjust, HoldClass)> {
        self.held
            .iter_mut()
            .take(self.capacity)
            .flatten()
            .find(|(k, _)| *k == a)
    }

    /// Puts `a` down as `class` in a free entry: `false` when none is free.
    fn insert(&mut self, a: Adjust, class: HoldClass) -> bool {
        match self
            .held
            .iter_mut()
            .take(self.capacity)
            .find(|e| e.is_none())
        {
            Some(free) => {
                *free = Some((a, class));
                true
            }
            None => false,
        }
    }

    /// Takes `a`'s entry out: its class, if it was down.
    fn remove(&mut self, a: Adjust) -> Option<HoldClass> {
        self.held
            .iter_mut()
            .find(|e| e.is_some_and(|(k, _)| k == a))
            .and_then(Option::take)
            .map(|(_, class)| class)
    }

    /// Whether a key down holds the loading state.
    fn blocking(&self) -> bool {
        self.held.iter().flatten().any(|(_, c)| c.blocks())
    }
}

/// One of the three volumes, shared. Its percent and its write intent are
/// one word, so every reader sees a pair the window thread stored, never
/// one half of a step: a save cannot write a percent with the intent of
/// another.
#[derive(Debug)]
struct LiveVolume {
    /// The percent, with [`INTENT`] set once the player has set it.
    state: AtomicU32,
    /// The volume as loaded, exact (`f32` bits), which plays until the
    /// player sets it.
    loaded: AtomicU32,
}

/// The write intent's bit in [`LiveVolume::state`], above any percent.
const INTENT: u32 = 1 << 31;

impl LiveVolume {
    fn new(v: Volume) -> Self {
        Self {
            state: AtomicU32::new(Self::pack(v)),
            loaded: AtomicU32::new((v.percent as f32 / 100.0).to_bits()),
        }
    }

    const fn pack(v: Volume) -> u32 {
        (v.percent & !INTENT) | if v.intent { INTENT } else { 0 }
    }

    fn get(&self) -> Volume {
        let state = self.state.load(Ordering::Acquire);
        Volume {
            percent: state & !INTENT,
            intent: state & INTENT != 0,
        }
    }

    /// What plays: as loaded until the player sets it.
    fn playing(&self) -> f32 {
        let v = self.get();
        if v.intent {
            v.percent as f32 / 100.0
        } else {
            f32::from_bits(self.loaded.load(Ordering::Acquire))
        }
    }

    fn set(&self, v: Volume) {
        self.state.store(Self::pack(v), Ordering::Release);
    }
}

/// The values, shared, with tuning acceptance.
#[derive(Debug)]
pub struct LiveTuning {
    system: LiveVolume,
    key: LiveVolume,
    background: LiveVolume,
    display_offset_us: AtomicI64,
    input_offset_us: AtomicI64,
    /// Counts the changes, so readers notice one.
    version: AtomicU64,
    /// Whether the end screen shows: only it takes the input offset keys.
    end_screen: AtomicBool,
    /// The step lock, with the window side's acceptance state: held by a
    /// step, by closing the end screen and by every acceptance change and
    /// copy, so an input offset step is either in the next play's values or
    /// refused, never lost between the two. The render thread reads the
    /// values without it.
    step: Mutex<Window>,
    /// The activity record: the window side's section written under the
    /// lock, the input side's by the input thread's tap without it, with
    /// the generation whose recording the input thread opened last.
    record: Arc<ActivityRecord>,
}

impl LiveTuning {
    /// The values `t`, with no end screen shown.
    pub fn new(t: Tuning) -> Self {
        Self {
            system: LiveVolume::new(t.system),
            key: LiveVolume::new(t.key),
            background: LiveVolume::new(t.background),
            display_offset_us: AtomicI64::new(t.display_offset_us),
            input_offset_us: AtomicI64::new(t.input_offset_us),
            version: AtomicU64::new(0),
            end_screen: AtomicBool::new(false),
            step: Mutex::new(Window::new()),
            record: Arc::default(),
        }
    }

    /// The values with each volume as `device` loaded it, exact (between
    /// whole percents, as `Tuning` keeps it), playing until the player
    /// sets it.
    pub fn with_loaded_volumes(self, device: &DeviceSettings) -> Self {
        for channel in Channel::ALL {
            self.channel(channel)
                .loaded
                .store(device.volume(channel).to_bits(), Ordering::Release);
        }
        self
    }

    /// `channel`'s shared volume.
    const fn channel(&self, channel: Channel) -> &LiveVolume {
        match channel {
            Channel::System => &self.system,
            Channel::Key => &self.key,
            Channel::Background => &self.background,
        }
    }

    /// The step lock.
    fn window(&self) -> MutexGuard<'_, Window> {
        self.step.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The activity record, for the input thread's tap to write its
    /// section of and to read the focus losses at an opening.
    pub const fn activity(&self) -> &Arc<ActivityRecord> {
        &self.record
    }

    /// The window's focus losses as last written: what an opening compares
    /// with the generation it accepted.
    pub fn focus_losses(&self) -> u64 {
        self.record.window.focus_losses()
    }

    /// Writes the window side's section from `w`, the step lock held.
    fn publish(&self, w: &Window) {
        self.record.window.publish(w.section());
    }

    /// `channel`'s volume to play: as loaded until the player sets it, then
    /// its percent, which is what [`Tuning::apply_to`] writes.
    pub fn volume(&self, channel: Channel) -> f32 {
        self.channel(channel).playing()
    }

    /// Sets `channel` to `percent`, held within 0 to unity, with its write
    /// intent, even at an unchanged percent: the native setter a selection
    /// skin's volume slider goes through. It plays from the next sync and
    /// is written at the next settings write, as a volume key's step is.
    /// Returns whether anything changed.
    pub fn set_volume(&self, channel: Channel, percent: u32) -> bool {
        let _w = self.window();
        let new = Volume {
            percent: percent.min(MAX_VOLUME_PERCENT),
            intent: true,
        };
        let live = self.channel(channel);
        if live.get() == new {
            return false;
        }
        live.set(new);
        self.version.fetch_add(1, Ordering::AcqRel);
        true
    }

    /// The current values. Only the window thread changes them, one at a
    /// time, so a read between two changes sees each value as it is.
    pub fn get(&self) -> Tuning {
        Tuning {
            system: self.system.get(),
            key: self.key.get(),
            background: self.background.get(),
            display_offset_us: self.display_offset_us.load(Ordering::Acquire),
            input_offset_us: self.input_offset_us.load(Ordering::Acquire),
        }
    }

    /// The display offset now, µs: what the adjustments' driver reads at
    /// each drain.
    pub fn display_offset_us(&self) -> i64 {
        self.display_offset_us.load(Ordering::Acquire)
    }

    /// How many changes there have been.
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    /// One step of a settings key, not from a key the window routes (a
    /// development script's): the input offset keys work on the end screen
    /// only, so a play never changes its own input offset (design.md
    /// "Offset Changes and the Watermark"). A change moves the revision.
    /// Returns whether a value changed.
    #[cfg(any(test, feature = "dev-tools"))]
    pub fn adjust(&self, a: Adjust) -> bool {
        let mut w = self.window();
        if self.refused(a) {
            return false;
        }
        let changed = self.step_value(a);
        if changed {
            w.bump(None);
            self.publish(&w);
        }
        changed
    }

    /// Whether `a` is an input offset key while the end screen does not
    /// show: refused, it is neither a change nor activity (design.md "Play
    /// Lifecycle", tuning while loading).
    fn refused(&self, a: Adjust) -> bool {
        a.is_input_offset() && !self.end_screen.load(Ordering::Acquire)
    }

    /// Steps the value `a` owns, the step lock held: whether it changed.
    fn step_value(&self, a: Adjust) -> bool {
        let old = self.get();
        let new = old.adjust(a);
        if new == old {
            return false;
        }
        // Only the value the key owns is stored.
        match a {
            Adjust::VolumeDown | Adjust::VolumeUp => {
                // `Tuning::adjust` sets only a volume whose percent moves.
                self.key.set(new.key);
                self.background.set(new.background);
            }
            Adjust::DisplayOffsetDown | Adjust::DisplayOffsetUp => {
                self.display_offset_us
                    .store(new.display_offset_us, Ordering::Release);
            }
            Adjust::InputOffsetDown | Adjust::InputOffsetUp => {
                self.input_offset_us
                    .store(new.input_offset_us, Ordering::Release);
            }
        }
        self.version.fetch_add(1, Ordering::AcqRel);
        true
    }

    /// Settings key `a` had `event` at `at`, from the window thread: by its
    /// class ([`HoldClass`]), a press steps the value and holds, a repeat of
    /// a fresh hold steps again, and a release of a key that holds counts;
    /// each moves the revision and the last activity. A press while
    /// acceptance is closed, or before the loading state began, steps
    /// nothing; one that does not fit is an overflow. A refused input offset
    /// key is nothing at all. Returns whether a value changed.
    pub fn key(&self, a: Adjust, event: KeyEvent, at: TimeUs) -> bool {
        let mut w = self.window();
        let changed = self.key_locked(&mut w, a, event, at);
        // Written before the lock is let go.
        self.publish(&w);
        changed
    }

    /// [`key`](Self::key), the step lock held.
    fn key_locked(&self, w: &mut Window, a: Adjust, event: KeyEvent, at: TimeUs) -> bool {
        w.normalize(self.record.opened());
        let refused = self.refused(a);
        // The key is observed and validated in this one step: under a
        // closed ingress word (the decision screen) it is held, unarmed,
        // and is no activity.
        let admitted = self.record.ingress().is_open();
        match event {
            KeyEvent::Press => {
                if refused || !w.focused {
                    return false;
                }
                let class = if !admitted || matches!(w.acceptance, Acceptance::Closed { .. }) {
                    HoldClass::GapDiscarded
                } else if at.0 < w.epoch_start.0 {
                    HoldClass::PreLoading
                } else {
                    HoldClass::Fresh
                };
                if let Some(entry) = w.entry(a) {
                    entry.1 = class;
                } else if !w.insert(a, class) {
                    if class.blocks() {
                        w.overflow = true;
                        w.bump(Some(at));
                    }
                    return false;
                }
                if class != HoldClass::Fresh {
                    return false;
                }
                w.bump(Some(at));
                self.step_value(a)
            }
            KeyEvent::Repeat => {
                let fresh = w.entry(a).is_some_and(|e| e.1 == HoldClass::Fresh);
                if refused || !fresh || !admitted || w.acceptance != Acceptance::Open {
                    return false;
                }
                w.bump(Some(at));
                self.step_value(a)
            }
            KeyEvent::Release => {
                if w.remove(a).is_some_and(HoldClass::blocks) && admitted {
                    w.bump(Some(at));
                }
                false
            }
        }
    }

    /// The window gained or lost focus at `at`. A loss disarms every key
    /// down ([`HoldClass::FocusDisarmed`]) and clears an overflow; a return
    /// counts as activity, so the quiet wait runs from it. Either moves the
    /// revision; the same focus again changes nothing.
    pub fn focus(&self, focused: bool, at: TimeUs) {
        let mut w = self.window();
        w.normalize(self.record.opened());
        if w.focused == focused {
            return;
        }
        w.focused = focused;
        if focused {
            // A return under a closed ingress word is no activity.
            if self.record.ingress().is_open() {
                w.bump(Some(at));
            }
        } else {
            for (_, class) in w.held.iter_mut().flatten() {
                *class = HoldClass::FocusDisarmed;
            }
            w.overflow = false;
            w.lost_since_reopen = true;
            w.focus_losses = w.focus_losses.wrapping_add(1);
            w.bump(None);
        }
        // Written before the window's other focus state, which the input
        // thread samples: an opening it is asked for sees the loss here.
        self.publish(&w);
    }

    /// A loading state begins at `at` (a chart chosen to play, a practice
    /// Start): every key down that would hold is held from before it
    /// ([`HoldClass::PreLoading`]), and acceptance is open.
    pub fn enter_loading(&self, at: TimeUs) {
        let mut w = self.window();
        w.epoch_start = at;
        for (_, class) in w.held.iter_mut().flatten() {
            if matches!(class, HoldClass::Fresh | HoldClass::GapDiscarded) {
                *class = HoldClass::PreLoading;
            }
        }
        w.acceptance = Acceptance::Open;
        w.lost_since_reopen = false;
        self.publish(&w);
    }

    /// The decision screen's choice (design.md "Play Lifecycle", the
    /// decision screen): the ingress word closes in a new generation, so
    /// nothing observed before acts after it, every settings key down is
    /// unarmed until pressed again, and `also` (the controls' own epoch)
    /// runs in the same step.
    pub fn close_ingress(&self, also: impl FnOnce()) {
        let mut w = self.window();
        self.record.set_ingress(self.record.ingress().next(false));
        for (_, class) in w.held.iter_mut().flatten() {
            if *class == HoldClass::Fresh {
                *class = HoldClass::GapDiscarded;
            }
        }
        also();
        self.publish(&w);
    }

    /// The decision screen is left (its deadline, the practice page, a
    /// return to selection): the ingress word opens in a new generation,
    /// and `also` runs in the same step. Nothing when it is open: a
    /// loading state without a decision screen drops nothing in transit.
    pub fn open_ingress(&self, also: impl FnOnce()) {
        let _w = self.window();
        let word = self.record.ingress();
        if !word.is_open() {
            self.record.set_ingress(word.next(true));
            also();
        }
    }

    /// Runs `f` with the ingress word, the step lock held, so what it
    /// validates acts before the word can change.
    pub fn with_ingress<R>(&self, f: impl FnOnce(Ingress) -> R) -> R {
        let _w = self.window();
        f(self.record.ingress())
    }

    /// Whether the step lock is free now (tests: the meeting point between
    /// a drain's validation and its action finds it held).
    #[cfg(all(test, feature = "dev-tools"))]
    pub fn step_free(&self) -> bool {
        self.step.try_lock().is_ok()
    }

    /// A copy of the tuning, the step lock held: the values, and the
    /// activity record read as one snapshot (both sides' revisions, holds
    /// and last activity, overflow, focus and its losses). The reducer's
    /// count is 0: its owner adds it. Copies only: nothing allocates,
    /// waits or calls back.
    pub fn snapshot(&self) -> TuningSnapshot {
        let w = self.window();
        self.copy(&w)
    }

    /// [`snapshot`](Self::snapshot), the step lock held. A read of the
    /// record that stays unstable gives an unstable copy: never quiet,
    /// never unchanged.
    fn copy(&self, w: &Window) -> TuningSnapshot {
        let values = Some(self.get());
        let Some(read) = self.record.read() else {
            return TuningSnapshot {
                stable: false,
                values,
                revision: AcceptanceRevision {
                    window: w.revision,
                    input: u64::MAX,
                    reducer: 0,
                },
                held: true,
                overflow: w.overflow,
                focused: w.focused,
                focus_losses: w.focus_losses,
                last_activity: w.last,
            };
        };
        let (window, input) = (read.window, read.input);
        let last = match (window.last, input.last) {
            (Some(a), Some(b)) => Some(TimeUs(a.0.max(b.0))),
            (a, b) => a.or(b),
        };
        TuningSnapshot {
            stable: true,
            values,
            revision: AcceptanceRevision {
                window: window.revision,
                input: input.revision,
                reducer: 0,
            },
            held: window.held || input.held,
            overflow: window.overflow,
            focused: !window.unfocused,
            focus_losses: window.focus_losses,
            last_activity: last,
        }
    }

    /// Closes acceptance until candidate `generation`'s recording opens,
    /// and returns the tuning as it closed ([`snapshot`](Self::snapshot)).
    pub fn close(&self, generation: u32) -> TuningSnapshot {
        let mut w = self.window();
        w.acceptance = Acceptance::Closed {
            reopen_at: generation,
        };
        self.copy(&w)
    }

    /// The opening's revalidation, the step lock held: when the copy now
    /// is unchanged since `at_o1` at `now` (both sides' revisions,
    /// [`TuningSnapshot::unchanged_since`]; the reducer's is its owner's),
    /// acceptance closes until candidate `generation`'s recording opens.
    /// Whether it closed.
    pub fn close_unchanged(&self, at_o1: &TuningSnapshot, generation: u32, now: TimeUs) -> bool {
        let mut w = self.window();
        let mut copy = self.copy(&w);
        copy.revision.reducer = at_o1.revision.reducer;
        let unchanged = copy.unchanged_since(at_o1, now);
        if unchanged {
            w.acceptance = Acceptance::Closed {
                reopen_at: generation,
            };
        }
        unchanged
    }

    /// Reopens acceptance.
    pub fn reopen(&self) {
        let mut w = self.window();
        w.acceptance = Acceptance::Open;
        w.lost_since_reopen = false;
    }

    /// Whether focus was lost since acceptance last reopened (or the
    /// loading state began).
    pub fn focus_lost_since_reopen(&self) -> bool {
        self.window().lost_since_reopen
    }

    /// Whether the end screen shows: the input offset keys work.
    pub fn end_screen_shown(&self) -> bool {
        self.end_screen.load(Ordering::Acquire)
    }

    /// Acceptance as it stands, a closed one whose candidate opened read
    /// as open (tests).
    #[cfg(test)]
    pub fn acceptance(&self) -> Acceptance {
        let mut w = self.window();
        w.normalize(self.record.opened());
        w.acceptance
    }

    /// The settings keys down, with their classes (tests).
    #[cfg(test)]
    pub fn held(&self) -> Vec<(Adjust, HoldClass)> {
        self.window().held.iter().flatten().copied().collect()
    }

    /// Takes at most `n` keys down from now on (tests: an overflow).
    #[cfg(test)]
    pub fn set_capacity(&self, n: usize) {
        self.window().capacity = n.min(MAX_HELD);
    }

    /// The end screen shows: the input offset keys work.
    pub fn open_end_screen(&self) {
        self.end_screen.store(true, Ordering::Release);
    }

    /// The result screen is left (a play is about to start): the input
    /// offset keys stop working, and the values the play starts with are
    /// returned, in one step with respect to [`adjust`](Self::adjust) and
    /// [`key`](Self::key). An input offset key down now is dropped from the
    /// held set in the same step: its value stays, and its repeats and
    /// release, refused from here, count nothing (design.md "Play
    /// Lifecycle", tuning while loading).
    pub fn close_end_screen(&self) -> Tuning {
        let mut w = self.window();
        self.end_screen.store(false, Ordering::Release);
        for entry in &mut w.held {
            if entry.is_some_and(|(k, _)| k.is_input_offset()) {
                *entry = None;
            }
        }
        self.publish(&w);
        self.get()
    }
}

/// The settings keys' values as last delivered (to the audio thread and the
/// end screen): nothing, until the first delivery.
#[derive(Debug, Default)]
pub struct Delivered(Option<u64>);

impl Delivered {
    /// The values, if they changed since the last delivery or none was
    /// made yet.
    pub fn take_new(&mut self, tuning: &LiveTuning) -> Option<Tuning> {
        let version = tuning.version();
        if self.0 == Some(version) {
            return None;
        }
        self.0 = Some(version);
        Some(tuning.get())
    }
}

/// `device.toml` and `player.toml` as the settings keys, the select
/// screen's preset and its option panels leave them.
#[derive(Debug)]
pub struct SettingsFiles {
    root: DataRoot,
    /// What the files hold: as loaded, then as last written.
    written: Settings,
    /// The play preset the select screen chose, written with the rest.
    preset: String,
    /// Why `player.toml` could not be written, until it is or holds what
    /// is wanted.
    player_error: Option<String>,
    /// The play adjustments' settings as the reducer last left them,
    /// written with the rest; as loaded until set.
    options: Option<game::PlayOptions>,
    /// The values the option panels edit beside the play options (the
    /// lane option, the displayed gauge, `on_failure`, `target` and
    /// `[bga]`), written with the rest; as loaded until set.
    choices: PanelChoices,
}

/// What `player.toml` holds of the option panels' items beside the play
/// options (design.md "Input", option panels).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelChoices {
    /// `lane_option`.
    pub lane_option: game::LaneOptionSetting,
    pub ln_mode: game::LnModeSetting,
    pub assist: bms_model::AssistOptions,
    /// `displayed_gauge`.
    pub gauge: usize,
    /// `on_failure`.
    pub on_failure: game::FailureAction,
    pub gauge_shift_floor: game::GaugeShiftFloor,
    /// `target`.
    pub target: game::ScoreTarget,
    /// `[bga]`.
    pub bga: game::BgaSettings,
}

impl PanelChoices {
    /// The choices `player` holds.
    #[must_use]
    pub const fn of(player: &game::PlayerSettings) -> Self {
        Self {
            lane_option: player.lane_option,
            ln_mode: player.ln_mode,
            assist: player.assist.options(),
            gauge: player.displayed_gauge,
            on_failure: player.on_failure,
            gauge_shift_floor: player.gauge_shift_floor,
            target: player.target,
            bga: player.bga,
        }
    }

    /// Stores them into `player`.
    pub const fn apply_to(self, player: &mut game::PlayerSettings) {
        player.lane_option = self.lane_option;
        player.ln_mode = self.ln_mode;
        player.assist = game::AssistSettings::of(self.assist);
        player.displayed_gauge = self.gauge;
        player.on_failure = self.on_failure;
        player.gauge_shift_floor = self.gauge_shift_floor;
        player.target = self.target;
        player.bga = self.bga;
    }
}

impl SettingsFiles {
    /// The files in `root`, holding `loaded`.
    pub fn new(root: DataRoot, loaded: Settings) -> Self {
        Self {
            root,
            preset: loaded.player.preset.clone(),
            choices: PanelChoices::of(&loaded.player),
            written: loaded,
            player_error: None,
            options: None,
        }
    }

    /// The play adjustments' settings `player.toml` is to hold from now
    /// on: the ones every accepted change left ([`game::AdjustDriver::options`]).
    pub const fn set_options(&mut self, options: game::PlayOptions) {
        self.options = Some(options);
    }

    /// The play adjustments' settings `player.toml` is to hold: as set,
    /// else as loaded; `None` only for loaded ones out of range, which
    /// startup refuses.
    pub fn play_options(&self) -> Option<game::PlayOptions> {
        self.options.or_else(|| self.written.player.options().ok())
    }

    /// The data root the files are in (tests).
    #[cfg(all(test, feature = "dev-tools"))]
    pub const fn root(&self) -> &DataRoot {
        &self.root
    }

    /// The failure handling `player.toml` is to hold.
    pub const fn on_failure(&self) -> game::FailureAction {
        self.choices.on_failure
    }

    /// The target setting `player.toml` is to hold.
    pub const fn target(&self) -> game::ScoreTarget {
        self.choices.target
    }

    /// The option panels' items beside the play options that
    /// `player.toml` is to hold.
    pub const fn choices(&self) -> PanelChoices {
        self.choices
    }

    pub const fn assist(&self) -> bms_model::AssistOptions {
        self.choices.assist
    }

    /// The option panels' items beside the play options `player.toml` is
    /// to hold from now on, written at the next write (design.md
    /// "Settings Files").
    pub const fn set_choices(&mut self, choices: PanelChoices) {
        self.choices = choices;
    }

    /// The play preset `player.toml` is to hold.
    pub fn preset(&self) -> &str {
        &self.preset
    }

    /// Why `player.toml` could not be written at the last write that
    /// tried, while it does not hold what is wanted.
    pub fn player_error(&self) -> Option<&str> {
        self.player_error.as_deref()
    }

    /// Chooses the play preset `name` and writes it at once, with the
    /// values `t` and the periods the audio output queues, as
    /// [`write`](Self::write) does (design.md "Settings Files").
    ///
    /// # Errors
    ///
    /// Why `player.toml` could not be written: the choice is kept and
    /// written at the next write.
    pub fn choose_preset(
        &mut self,
        name: &str,
        t: Tuning,
        queued_periods: u32,
    ) -> Result<(), String> {
        name.clone_into(&mut self.preset);
        self.write(t, queued_periods);
        match &self.player_error {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }

    /// Writes the values `t` and the periods the audio output queues into
    /// the file that holds each, atomically and only when it changes.
    /// Called when a play ends and when the run ends, never during a play.
    /// A file that cannot be written keeps its old content and is tried
    /// again at the next call. Returns the files written.
    pub fn write(&mut self, t: Tuning, queued_periods: u32) -> Vec<&'static str> {
        let mut next = self.written.clone();
        t.apply_to(&mut next);
        next.device.queued_periods = queued_periods;
        next.player.preset.clone_from(&self.preset);
        if let Some(options) = &self.options {
            next.player.set_options(options);
        }
        self.choices.apply_to(&mut next.player);
        let mut wrote = Vec::new();
        if next.device != self.written.device {
            let path = self.root.device_settings();
            match save_settings(&path, &next.device) {
                Ok(()) => {
                    self.written.device = next.device;
                    wrote.push("device.toml");
                }
                Err(e) => eprintln!("{}: {}", path.display(), Chain(&e)),
            }
        }
        if next.player == self.written.player {
            self.player_error = None;
        } else {
            let path = self.root.player_settings();
            match save_settings(&path, &next.player) {
                Ok(()) => {
                    self.written.player = next.player;
                    self.player_error = None;
                    wrote.push("player.toml");
                }
                Err(e) => {
                    let why = Chain(&e).to_string();
                    eprintln!("{}: {why}", path.display());
                    self.player_error = Some(why);
                }
            }
        }
        for name in &wrote {
            println!("settings: wrote {name}");
        }
        wrote
    }
}

#[cfg(test)]
mod tests {
    use bms_model::TimeUs;
    use game::{Adjust, Channel, Tuning, Volume};

    use super::{
        Acceptance, Delivered, HoldClass, KeyEvent, LiveTuning, LiveVolume, SettingsFiles,
    };

    const S: i64 = 1_000_000;

    /// A6: after the opening's snapshot, a display offset press and
    /// release stamped before the last activity moves the window's
    /// revision by 2 and leaves the last activity: the revalidation finds
    /// the change and does not close, though the quiet wait would not.
    #[test]
    fn an_older_stamped_change_after_o1_retries() {
        let t = LiveTuning::new(start());
        t.enter_loading(TimeUs(0));
        assert!(t.key(Adjust::DisplayOffsetUp, KeyEvent::Press, TimeUs(5 * S)));
        assert!(!t.key(
            Adjust::DisplayOffsetUp,
            KeyEvent::Release,
            TimeUs(5 * S + 1)
        ));
        let at_o1 = t.snapshot();
        assert_eq!(at_o1.last_activity, Some(TimeUs(5 * S + 1)));
        assert!(t.key(Adjust::DisplayOffsetUp, KeyEvent::Press, TimeUs(4 * S)));
        assert!(!t.key(
            Adjust::DisplayOffsetUp,
            KeyEvent::Release,
            TimeUs(4 * S + 1)
        ));
        let now = t.snapshot();
        assert_eq!(now.revision.window, at_o1.revision.window + 2);
        assert_eq!(now.last_activity, at_o1.last_activity);
        assert_eq!(
            now.values.map(|v| v.display_offset_us),
            at_o1.values.map(|v| v.display_offset_us + 1_000)
        );
        assert!(now.quiet_at(TimeUs(6 * S + 1)), "quiet by the time stamps");
        assert!(!now.unchanged_since(&at_o1, TimeUs(6 * S + 1)));
        assert!(
            !t.close_unchanged(&at_o1, 3, TimeUs(6 * S + 1)),
            "a local retry"
        );
        assert_eq!(t.acceptance(), Acceptance::Open);
        // The next opening's snapshot closes.
        let again = t.snapshot();
        assert!(t.close_unchanged(&again, 3, TimeUs(6 * S + 1)));
        assert_eq!(t.acceptance(), Acceptance::Closed { reopen_at: 3 });
    }

    /// A8: a press that does not fit the held set is an overflow: it steps
    /// nothing, moves the revision and the last activity, and holds the
    /// loading state and the opening after every key is released, until
    /// focus loss clears it.
    #[test]
    fn an_overflowing_hold_blocks_the_opening() {
        let t = LiveTuning::new(start());
        t.set_capacity(1);
        assert!(t.key(Adjust::VolumeDown, KeyEvent::Press, TimeUs(S)));
        let before = t.snapshot();
        assert!(!t.key(Adjust::DisplayOffsetUp, KeyEvent::Press, TimeUs(2 * S)));
        let over = t.snapshot();
        assert!(over.overflow);
        assert_eq!(over.revision.window, before.revision.window + 1);
        assert_eq!(over.last_activity, Some(TimeUs(2 * S)));
        assert_eq!(
            over.values, before.values,
            "the overflowing press stepped nothing"
        );
        assert_eq!(t.held(), [(Adjust::VolumeDown, HoldClass::Fresh)]);
        t.key(Adjust::VolumeDown, KeyEvent::Release, TimeUs(3 * S));
        t.key(Adjust::DisplayOffsetUp, KeyEvent::Release, TimeUs(3 * S));
        let released = t.snapshot();
        assert!(t.held().is_empty());
        assert!(released.overflow && !released.held);
        assert!(!released.quiet_at(TimeUs(100 * S)));
        assert!(!t.close_unchanged(&released, 1, TimeUs(100 * S)));
        t.focus(false, TimeUs(4 * S));
        assert!(!t.snapshot().overflow, "focus loss clears it");
        t.focus(true, TimeUs(5 * S));
        let back = t.snapshot();
        assert!(!back.quiet_at(TimeUs(6 * S - 1)) && back.quiet_at(TimeUs(6 * S)));
        assert!(t.close_unchanged(&back, 1, TimeUs(6 * S)));
    }

    /// The decision screen's epoch at the settings keys (E5, E16b, N6): a
    /// key held at the choice is unarmed, its repeats step nothing; a
    /// press in the epoch is held, steps nothing and is no activity; at
    /// the deadline the loading state holds on it; after the epoch it
    /// steps only on a fresh press (the positive control).
    #[test]
    fn a_settings_key_in_the_decision_epoch_needs_a_fresh_press() {
        let t = LiveTuning::new(start());
        assert!(t.key(Adjust::VolumeDown, KeyEvent::Press, TimeUs(S)));
        t.close_ingress(|| {});
        assert_eq!(t.held(), [(Adjust::VolumeDown, HoldClass::GapDiscarded)]);
        let closed = t.snapshot();
        assert!(!t.key(Adjust::VolumeDown, KeyEvent::Repeat, TimeUs(2 * S)));
        assert!(!t.key(Adjust::DisplayOffsetUp, KeyEvent::Press, TimeUs(2 * S)));
        assert!(!t.key(Adjust::DisplayOffsetUp, KeyEvent::Release, TimeUs(2 * S)));
        assert!(!t.key(Adjust::DisplayOffsetUp, KeyEvent::Press, TimeUs(3 * S)));
        let pressed = t.snapshot();
        assert_eq!(pressed.values, closed.values);
        assert_eq!(pressed.revision.window, closed.revision.window);
        assert_eq!(pressed.last_activity, closed.last_activity);
        // The deadline: the loading state holds on both.
        t.enter_loading(TimeUs(4 * S));
        t.open_ingress(|| {});
        assert_eq!(
            t.held(),
            [
                (Adjust::VolumeDown, HoldClass::PreLoading),
                (Adjust::DisplayOffsetUp, HoldClass::PreLoading)
            ]
        );
        assert!(!t.key(Adjust::DisplayOffsetUp, KeyEvent::Repeat, TimeUs(5 * S)));
        assert_eq!(t.snapshot().values, closed.values);
        t.key(Adjust::DisplayOffsetUp, KeyEvent::Release, TimeUs(5 * S));
        assert!(t.key(Adjust::DisplayOffsetUp, KeyEvent::Press, TimeUs(6 * S)));
    }

    /// E11: a focus return during the decision screen is no activity; one
    /// after it is (the positive control).
    #[test]
    fn a_focus_return_in_the_decision_epoch_is_no_activity() {
        let t = LiveTuning::new(start());
        t.close_ingress(|| {});
        t.focus(false, TimeUs(S));
        let lost = t.snapshot();
        t.focus(true, TimeUs(2 * S));
        assert_eq!(t.snapshot().last_activity, lost.last_activity);
        t.open_ingress(|| {});
        t.focus(false, TimeUs(3 * S));
        t.focus(true, TimeUs(4 * S));
        assert_eq!(t.snapshot().last_activity, Some(TimeUs(4 * S)));
    }

    /// A4, a press routed after the loading state began but stamped
    /// before its epoch (a key event the window thread took late): held
    /// from before loading, so it holds the wait and steps nothing; its
    /// repeat neither; its release counts.
    #[test]
    fn a_press_stamped_before_the_epoch_is_held_from_before_loading() {
        let t = LiveTuning::new(start());
        t.enter_loading(TimeUs(2 * S));
        let began = t.snapshot();
        assert!(!t.key(Adjust::DisplayOffsetUp, KeyEvent::Press, TimeUs(S)));
        assert_eq!(t.held(), [(Adjust::DisplayOffsetUp, HoldClass::PreLoading)]);
        let pressed = t.snapshot();
        assert!(pressed.held, "it holds the wait");
        assert_eq!(pressed.values, began.values);
        assert_eq!(pressed.revision, began.revision);
        assert_eq!(pressed.last_activity, began.last_activity);
        assert!(!t.key(Adjust::DisplayOffsetUp, KeyEvent::Repeat, TimeUs(3 * S)));
        assert_eq!(t.snapshot(), pressed);
        assert!(!t.key(Adjust::DisplayOffsetUp, KeyEvent::Release, TimeUs(3 * S)));
        let released = t.snapshot();
        assert!(t.held().is_empty());
        assert!(!released.held);
        assert_eq!(released.values, began.values);
        assert_eq!(released.revision.window, began.revision.window + 1);
    }

    /// §2.10 R7 (finding 7): an input offset key held when the result is
    /// left is dropped from the held set as the keys are revoked, its value
    /// kept, no activity; the loading state that follows is not held, and
    /// the key's repeat and release change nothing.
    #[test]
    fn a_held_offset_key_is_dropped_at_the_revocation() {
        let t = LiveTuning::new(start());
        t.open_end_screen();
        assert!(t.key(Adjust::InputOffsetUp, KeyEvent::Press, TimeUs(S)));
        assert_eq!(t.held(), [(Adjust::InputOffsetUp, HoldClass::Fresh)]);
        let held = t.snapshot();
        assert!(held.held);
        assert_eq!(t.close_end_screen().input_offset_us, 3_000);
        assert!(t.held().is_empty());
        let revoked = t.snapshot();
        assert!(!revoked.held);
        assert_eq!(revoked.revision, held.revision, "no activity");
        t.enter_loading(TimeUs(2 * S));
        let loading = t.snapshot();
        assert!(loading.quiet_at(TimeUs(2 * S)));
        assert!(!t.key(Adjust::InputOffsetUp, KeyEvent::Repeat, TimeUs(3 * S)));
        assert!(!t.key(Adjust::InputOffsetUp, KeyEvent::Release, TimeUs(4 * S)));
        assert_eq!(t.snapshot(), loading);
        assert_eq!(t.get().input_offset_us, 3_000);
    }

    /// A9: an input offset key while the end screen does not show is
    /// refused: its press, repeat and release change no value, move no
    /// revision or activity, and hold nothing.
    #[test]
    fn a_refused_offset_key_is_not_activity() {
        let t = LiveTuning::new(start());
        t.enter_loading(TimeUs(0));
        let before = t.snapshot();
        for a in [Adjust::InputOffsetDown, Adjust::InputOffsetUp] {
            for e in [KeyEvent::Press, KeyEvent::Repeat, KeyEvent::Release] {
                assert!(!t.key(a, e, TimeUs(S)), "{a:?} {e:?}");
                assert!(t.held().is_empty(), "{a:?} {e:?}");
                assert_eq!(t.snapshot(), before, "{a:?} {e:?}");
            }
        }
        assert!(before.quiet_at(TimeUs(0)));
    }

    fn start() -> Tuning {
        let loaded = |percent| Volume {
            percent,
            intent: false,
        };
        Tuning {
            system: loaded(45),
            key: loaded(100),
            background: loaded(40),
            display_offset_us: 0,
            input_offset_us: 2_000,
        }
    }

    #[test]
    fn input_offset_keys_work_on_the_end_screen_only() {
        let t = LiveTuning::new(start());
        assert!(!t.adjust(Adjust::InputOffsetUp));
        assert!(!t.adjust(Adjust::InputOffsetDown));
        assert_eq!((t.get(), t.version()), (start(), 0));
        t.open_end_screen();
        assert!(t.adjust(Adjust::InputOffsetUp));
        assert_eq!(t.get().input_offset_us, 3_000);
        assert_eq!(t.version(), 1);
        // Closing it returns the values the next play starts with, and
        // refuses input offset steps from then on.
        assert_eq!(t.close_end_screen().input_offset_us, 3_000);
        assert!(!t.adjust(Adjust::InputOffsetDown));
        assert!(!t.adjust(Adjust::InputOffsetUp));
        assert_eq!(t.close_end_screen().input_offset_us, 3_000);
        assert_eq!(t.get().input_offset_us, 3_000);
    }

    /// A volume changed before the game thread first looks (during
    /// startup, after the engine took the loaded volume) is delivered at
    /// the first look; then only a new change is.
    #[test]
    fn the_first_look_delivers_a_change_made_before_it() {
        let t = LiveTuning::new(start());
        assert!(t.adjust(Adjust::VolumeDown));
        let mut seen = Delivered::default();
        assert_eq!(seen.take_new(&t).map(|v| v.key.percent), Some(95));
        assert_eq!(seen.take_new(&t), None);
        assert!(t.adjust(Adjust::VolumeDown));
        assert_eq!(seen.take_new(&t).map(|v| v.key.percent), Some(90));
        assert_eq!(seen.take_new(&t), None);
    }

    /// A volume between whole percents plays as loaded until the player
    /// sets it; other keys leave it, and the volume keys never move the
    /// system volume.
    #[test]
    fn the_loaded_volume_plays_until_a_volume_key_moves_it() {
        let device = game::DeviceSettings {
            system_volume: 0.45,
            key_volume: 0.004,
            background_volume: 0.999,
            ..game::DeviceSettings::default()
        };
        let settings = game::Settings {
            device: device.clone(),
            player: game::PlayerSettings::default(),
        };
        let t = LiveTuning::new(Tuning::of(&settings)).with_loaded_volumes(&device);
        assert_eq!(t.volume(Channel::Key), 0.004);
        assert!(t.adjust(Adjust::DisplayOffsetUp));
        assert_eq!(t.volume(Channel::Key), 0.004);
        // Background 0.999 is 100 %: F4 moves the key volume only.
        assert!(t.adjust(Adjust::VolumeUp));
        assert_eq!(t.volume(Channel::Key), 0.05);
        assert_eq!(t.volume(Channel::Background), 0.999);
        assert!(t.adjust(Adjust::VolumeDown));
        assert_eq!(t.volume(Channel::Key), 0.0);
        assert_eq!(t.volume(Channel::Background), 0.95);
        assert_eq!(t.volume(Channel::System).to_bits(), 0.45f32.to_bits());
        // What plays is what is written.
        let mut written = settings.clone();
        t.get().apply_to(&mut written);
        for channel in Channel::ALL {
            assert_eq!(
                written.device.volume(channel).to_bits(),
                t.volume(channel).to_bits(),
                "{channel:?}"
            );
        }
        // Without a loaded volume, the whole percent plays.
        assert_eq!(LiveTuning::new(start()).volume(Channel::Key), 1.0);
    }

    /// A save reads each volume's percent and write intent as one pair the
    /// window thread stored: while a first F3 (75 loaded, then 70 set) and
    /// its undo race a reader, the reader sees only those two pairs, never
    /// 75 with the intent (which would write 0.75 while 0.70 plays) or 70
    /// without it.
    #[test]
    fn a_save_never_reads_half_a_volume_step() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let loaded = Volume {
            percent: 75,
            intent: false,
        };
        let stepped = Volume {
            percent: 70,
            intent: true,
        };
        let v = LiveVolume::new(loaded);
        let done = AtomicBool::new(false);
        let torn = std::thread::scope(|s| {
            s.spawn(|| {
                for _ in 0..2_000_000 {
                    v.set(stepped);
                    v.set(loaded);
                }
                done.store(true, Ordering::Release);
            });
            let mut torn = 0_u64;
            while !done.load(Ordering::Acquire) {
                let seen = v.get();
                if seen != loaded && seen != stepped {
                    torn += 1;
                }
            }
            torn
        });
        assert_eq!(torn, 0, "pairs no step stored");
    }

    /// The native setter sets the write intent even at the loaded percent,
    /// so the whole percent plays and is written, and counts as a change;
    /// the same percent again changes nothing, and a percent past unity is
    /// held there.
    #[test]
    fn a_set_volume_plays_and_is_written_as_set() {
        let device = game::DeviceSettings {
            key_volume: 0.754,
            ..game::DeviceSettings::default()
        };
        let settings = game::Settings {
            device: device.clone(),
            player: game::PlayerSettings::default(),
        };
        let t = LiveTuning::new(Tuning::of(&settings)).with_loaded_volumes(&device);
        assert_eq!(t.volume(Channel::Key), 0.754);
        assert!(t.set_volume(Channel::Key, 75));
        assert_eq!(t.version(), 1);
        assert_eq!(t.volume(Channel::Key), 0.75);
        let mut written = settings.clone();
        t.get().apply_to(&mut written);
        assert_eq!(written.device.key_volume, 0.75);
        assert_eq!(written.device.background_volume, 1.0);
        assert_eq!(written.device.system_volume, 1.0);
        assert!(!t.set_volume(Channel::Key, 75));
        assert_eq!(t.version(), 1);
        assert!(t.set_volume(Channel::System, 250));
        assert_eq!(t.volume(Channel::System), 1.0);
    }

    #[test]
    fn a_step_at_a_bound_changes_nothing() {
        let at = |key, background| {
            let mut t = start();
            t.key.percent = key;
            t.background.percent = background;
            LiveTuning::new(t)
        };
        // Both volumes at unity, or both silent: a step changes nothing.
        let t = at(100, 100);
        assert!(!t.adjust(Adjust::VolumeUp));
        assert_eq!(t.version(), 0);
        let silent = at(0, 0);
        assert!(!silent.adjust(Adjust::VolumeDown));
        assert_eq!(silent.get(), at(0, 0).get());
        // Key 100 and background 40: F4 moves the background only, F3 both.
        let t = LiveTuning::new(start());
        assert!(t.adjust(Adjust::VolumeUp));
        let set = |percent| Volume {
            percent,
            intent: true,
        };
        assert_eq!((t.get().key, t.get().background), (start().key, set(45)));
        assert!(t.adjust(Adjust::VolumeDown));
        assert!(t.adjust(Adjust::DisplayOffsetDown));
        assert_eq!(
            t.get(),
            Tuning {
                key: set(95),
                background: set(40),
                display_offset_us: -1_000,
                ..start()
            }
        );
        assert_eq!(t.get().system, start().system);
        assert_eq!(t.version(), 3);
    }

    /// The failure handling the select screen shows is the one
    /// `player.toml` was loaded with, and a preset write keeps it.
    #[test]
    fn the_failure_handling_is_the_loaded_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = game::DataRoot::new(dir.path().to_owned());
        let player = game::PlayerSettings {
            on_failure: game::FailureAction::PlayToEnd,
            ..game::PlayerSettings::default()
        };
        let loaded = game::Settings {
            device: game::DeviceSettings::default(),
            player,
        };
        let mut files = SettingsFiles::new(root.clone(), loaded.clone());
        assert_eq!(files.on_failure(), game::FailureAction::PlayToEnd);
        assert!(
            files
                .choose_preset("lr2-style", Tuning::of(&loaded), 2)
                .is_ok()
        );
        assert_eq!(files.on_failure(), game::FailureAction::PlayToEnd);
        assert_eq!(
            game::Settings::load(&root).unwrap().player.on_failure,
            game::FailureAction::PlayToEnd
        );
    }

    /// Every value the option panels edit round-trips through
    /// `player.toml` (design.md "Input", option panels): set in the files,
    /// written at the next write, and read back by the same validation as
    /// at startup, each the value set; an unchanged set writes nothing.
    #[test]
    fn the_panels_values_round_trip_through_player_toml() {
        let dir = tempfile::tempdir().unwrap();
        let root = game::DataRoot::new(dir.path().to_owned());
        let loaded = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let mut files = SettingsFiles::new(root.clone(), loaded.clone());
        let t = Tuning::of(&loaded);
        let mut options = files.play_options().unwrap();
        let mut h = options.hispeed();
        h.mode = game::SpeedMode::Classic;
        h.reference = game::HiSpeedReference::Minimum;
        h.green_target = 1234;
        options.set_hispeed(h).unwrap();
        let mut c = options.covers();
        c.sudden = game::Cover {
            amount: 120,
            on: true,
        };
        c.lift = game::Cover {
            amount: 40,
            on: false,
        };
        c.hidden = game::Cover {
            amount: 990,
            on: true,
        };
        options.set_covers(c).unwrap();
        let choices = super::PanelChoices {
            lane_option: game::LaneOptionSetting::SRandom,
            ln_mode: game::LnModeSetting::Hcn,
            assist: bms_model::AssistOptions::from_bits(0b101_0011).unwrap(),
            gauge: 2,
            on_failure: game::FailureAction::AutoShift,
            gauge_shift_floor: game::GaugeShiftFloor::AssistEasy,
            target: game::ScoreTarget::AaPlus,
            bga: game::BgaSettings {
                mode: game::BgaMode::Off,
                expand: game::BgaExpand::Full,
            },
        };
        files.set_options(options);
        files.set_choices(choices);
        assert_eq!(files.choices(), choices);
        assert_eq!(files.assist(), choices.assist);
        assert_eq!(files.write(t, 2), ["player.toml"]);
        let read = game::Settings::load(&root).unwrap().player;
        assert_eq!(read.options().unwrap(), options);
        assert_eq!(super::PanelChoices::of(&read), choices);
        assert!(files.write(t, 2).is_empty(), "nothing changed");
    }

    /// Only a changed file is written, and one that cannot be written is
    /// written at the next call.
    #[test]
    fn a_failed_write_is_tried_again_and_unchanged_files_are_left() {
        let dir = tempfile::tempdir().unwrap();
        let root = game::DataRoot::new(dir.path().to_owned());
        let loaded = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let mut files = SettingsFiles::new(root.clone(), loaded.clone());
        let t = Tuning::of(&loaded);
        assert!(files.write(t, 2).is_empty());
        assert!(!root.device_settings().exists());
        // `player.toml` cannot be written: a directory is in the way.
        std::fs::create_dir_all(root.player_settings().join("x")).unwrap();
        assert!(files.choose_preset("lr2-style", t, 2).is_err());
        assert!(files.write(t, 2).is_empty());
        std::fs::remove_dir_all(root.player_settings()).unwrap();
        assert_eq!(files.write(t, 2), ["player.toml"]);
        assert!(files.write(t, 2).is_empty());
        let s = game::Settings::load(&root).unwrap();
        assert_eq!(s.player.preset, "lr2-style");
        assert!(!root.device_settings().exists());
        assert_eq!(
            files.write(t.adjust(Adjust::VolumeDown), 2),
            ["device.toml"]
        );
    }

    /// A chosen preset is written to `player.toml` at once, with the values
    /// as they stand, and later writes keep it.
    #[test]
    fn a_chosen_preset_is_written_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let root = game::DataRoot::new(dir.path().to_owned());
        let loaded = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let mut files = SettingsFiles::new(root.clone(), loaded.clone());
        let t = Tuning::of(&loaded);
        assert_eq!(files.choose_preset("lr2-style", t, 2), Ok(()));
        let s = game::Settings::load(&root).unwrap();
        assert_eq!(s.player.preset, "lr2-style");
        assert_eq!(files.preset(), "lr2-style");
        let quieter = t.adjust(Adjust::VolumeDown);
        assert_eq!(files.write(quieter, 2), ["device.toml"]);
        let s = game::Settings::load(&root).unwrap();
        assert_eq!(s.player.preset, "lr2-style");
        assert_eq!(files.player_error(), None);
    }

    /// A write of changed values keeps `speculation` as `device.toml` was
    /// loaded with it: absent, `true` or `false`.
    #[test]
    fn a_tuning_write_keeps_speculation_as_read() {
        for speculation in [None, Some(true), Some(false)] {
            let dir = tempfile::tempdir().unwrap();
            let root = game::DataRoot::new(dir.path().to_owned());
            let loaded = game::Settings {
                device: game::DeviceSettings {
                    speculation,
                    ..game::DeviceSettings::default()
                },
                player: game::PlayerSettings::default(),
            };
            let mut files = SettingsFiles::new(root.clone(), loaded.clone());
            let quieter = Tuning::of(&loaded).adjust(Adjust::VolumeDown);
            assert_eq!(files.write(quieter, 3), ["device.toml"]);
            let text = std::fs::read_to_string(root.device_settings()).unwrap();
            assert_eq!(
                text.lines().any(|l| l.starts_with("speculation")),
                speculation.is_some(),
                "{text}"
            );
            let s = game::Settings::load(&root).unwrap();
            assert_eq!(s.device.speculation, speculation);
        }
    }

    /// The select screen's preset written to `player.toml` keeps the
    /// `[skins]` tables the file was loaded with, unchanged.
    #[test]
    fn a_chosen_preset_keeps_the_skin_choices() {
        let dir = tempfile::tempdir().unwrap();
        let root = game::DataRoot::new(dir.path().to_owned());
        std::fs::write(
            root.player_settings(),
            "version = 2\n[skins.play]\nroot = 'D:\\skins\\Mine'\nentry = 'play/play7.luaskin'\n\
             options = { \"Lane cover\" = \"On\" }\n\
             [skins.result]\nroot = 'D:/skins/R'\nentry = 'result.json'\n\
             files = { \"Background\" = \"b.png\" }\n",
        )
        .unwrap();
        let loaded = game::Settings::load(&root).unwrap();
        assert!(loaded.player.skins.play.is_some() && loaded.player.skins.result.is_some());
        let mut files = SettingsFiles::new(root.clone(), loaded.clone());
        let t = Tuning::of(&loaded);
        assert_eq!(files.choose_preset("lr2-style", t, 2), Ok(()));
        let s = game::Settings::load(&root).unwrap();
        assert_eq!(s.player.preset, "lr2-style");
        assert_eq!(s.player.skins, loaded.player.skins);
    }

    /// A chosen preset that cannot be written is kept, with the error, and
    /// written by the next ordinary write, which clears the error; choosing
    /// back the preset the file holds clears it too.
    #[test]
    fn a_preset_that_cannot_be_written_is_written_later() {
        let dir = tempfile::tempdir().unwrap();
        let root = game::DataRoot::new(dir.path().to_owned());
        let loaded = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let mut files = SettingsFiles::new(root.clone(), loaded.clone());
        let t = Tuning::of(&loaded);
        // `player.toml` cannot be written: a directory is in the way.
        std::fs::create_dir_all(root.player_settings().join("x")).unwrap();
        let Err(e) = files.choose_preset("tapestry", t, 2) else {
            panic!("written");
        };
        assert_eq!(files.player_error(), Some(e.as_str()));
        assert_eq!(files.preset(), "tapestry");
        std::fs::remove_dir_all(root.player_settings()).unwrap();
        assert_eq!(files.write(t, 2), ["player.toml"]);
        assert_eq!(files.player_error(), None);
        assert_eq!(
            game::Settings::load(&root).unwrap().player.preset,
            "tapestry"
        );
        // Failing again, then choosing back what the file holds.
        std::fs::remove_file(root.player_settings()).unwrap();
        std::fs::create_dir_all(root.player_settings().join("x")).unwrap();
        assert!(files.choose_preset("lr2-style", t, 2).is_err());
        assert_eq!(files.choose_preset("tapestry", t, 2), Ok(()));
        assert_eq!(files.player_error(), None);
    }

    /// A raised audio queue goes to `device.toml` alone; a write that fails
    /// is tried again at the next call, and the choice is not lost.
    #[test]
    fn a_raised_queue_is_written_to_device_toml_and_retried() {
        let dir = tempfile::tempdir().unwrap();
        let root = game::DataRoot::new(dir.path().to_owned());
        let loaded = game::Settings {
            device: game::DeviceSettings::default(),
            player: game::PlayerSettings::default(),
        };
        let mut files = SettingsFiles::new(root.clone(), loaded.clone());
        let t = Tuning::of(&loaded);
        // `device.toml` cannot be written: a directory is in the way.
        std::fs::create_dir_all(root.device_settings().join("x")).unwrap();
        assert!(files.write(t, 3).is_empty());
        std::fs::remove_dir_all(root.device_settings()).unwrap();
        assert_eq!(files.write(t, 3), ["device.toml"]);
        assert!(files.write(t, 3).is_empty());
        let s = game::Settings::load(&root).unwrap();
        assert_eq!(s.device.queued_periods, 3);
        assert!(!root.player_settings().exists());
        // Set back by hand and loaded again, the default is written as is.
        assert_eq!(files.write(t, 2), ["device.toml"]);
        assert_eq!(
            game::Settings::load(&root).unwrap().device.queued_periods,
            2
        );
    }
}
