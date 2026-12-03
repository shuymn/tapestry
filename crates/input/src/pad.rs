//! The controller's session commands from START and SELECT (design.md
//! "Controller Play Loop"): both held for the quit hold time post a quit,
//! where one alone has a meaning one released alone posts it, and on the
//! decision screen both pressed together post its cancel at once.
//!
//! The game thread says what the two keys mean now through a shared word
//! ([`PadScene`]): each change of meaning starts a new generation, which
//! ends a hold with nothing posted and leaves a key held into it without
//! effect until released and pressed again. The adjustment tap feeds
//! [`PadHold`] the two roles' presses and releases at their receive times,
//! arms the hold's deadline among its own deadlines, and posts what it
//! decides ([`PadPost`]) stamped with the generation it was decided in, so
//! a post that arrives after the meaning changed acts in no other state.
//! Nothing allocates after [`PadScene::new`].

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use bms_model::TimeUs;

/// The quit hold time's default, µs (`[controls] quit_hold_ms` 1000).
pub const QUIT_HOLD_DEFAULT_US: i64 = 1_000_000;

/// What START and SELECT mean in the current state (design.md "Controller
/// Play Loop", one press or both).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadMeaning {
    /// Nothing: selection, the practice page, a result, or no play loop
    /// at all.
    None,
    /// The decision screen from its leave time on: both pressed together
    /// post a quit, its cancel, at the later press, with no hold.
    Decision,
    /// The loading state, Arrange and Preparing: the hold quits, back to
    /// where the chart was chosen.
    Leave,
    /// READY and Playing: the hold quits (READY leaves the chart, Playing
    /// enters Closing).
    Play,
    /// Closing: one alone retries; the hold does nothing.
    Closing,
    /// The audio tail, its hold and fade-out, a round's ring-out: one
    /// alone and the hold both skip to the result.
    Tail,
}

impl PadMeaning {
    const fn code(self) -> u64 {
        match self {
            Self::None => 0,
            Self::Leave => 1,
            Self::Play => 2,
            Self::Closing => 3,
            Self::Tail => 4,
            Self::Decision => 5,
        }
    }

    const fn of(code: u64) -> Self {
        match code {
            1 => Self::Leave,
            2 => Self::Play,
            3 => Self::Closing,
            4 => Self::Tail,
            5 => Self::Decision,
            _ => Self::None,
        }
    }

    /// What both held for the quit hold time post.
    #[must_use]
    pub const fn held(self) -> Option<PadCommand> {
        match self {
            Self::Leave | Self::Play | Self::Tail => Some(PadCommand::Quit),
            Self::None | Self::Closing | Self::Decision => None,
        }
    }

    /// What one released alone posts.
    #[must_use]
    pub const fn alone(self) -> Option<PadCommand> {
        match self {
            Self::Closing => Some(PadCommand::Retry),
            Self::Tail => Some(PadCommand::Quit),
            Self::None | Self::Leave | Self::Play | Self::Decision => None,
        }
    }

    /// What both pressed together post at once, at the later press.
    #[must_use]
    pub const fn both(self) -> Option<PadCommand> {
        match self {
            Self::Decision => Some(PadCommand::Quit),
            Self::None | Self::Leave | Self::Play | Self::Closing | Self::Tail => None,
        }
    }
}

/// A session command the controller posts: the quit key's or the retry
/// key's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadCommand {
    /// As the quit key.
    Quit,
    /// As the retry key.
    Retry,
}

/// A command decided on the input thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PadPost {
    /// The command.
    pub command: PadCommand,
    /// The generation of [`PadScene`] it was decided in.
    pub generation: u64,
    /// Its receipt on the presentation clock: the hold's deadline, or the
    /// release's receive time.
    pub at: TimeUs,
    /// The earliest press it was decided from, on the same clock: the
    /// earlier of the two (both pressed together, the hold), or the press
    /// of the key released alone. The decision screen counts both pressed
    /// together only when this one too is at or after its leave time.
    pub first: TimeUs,
}

#[derive(Debug)]
struct SceneWords {
    /// `generation << 3 | meaning`.
    word: AtomicU64,
    /// When the current generation began, on the presentation clock,
    /// written before [`word`](Self::word).
    since: AtomicI64,
    /// The quit hold time, µs.
    hold_us: AtomicI64,
}

/// What START and SELECT mean now, written by the game thread and read by
/// the input thread at every event and boundary, with the quit hold time.
#[derive(Clone, Debug)]
pub struct PadScene(Arc<SceneWords>);

impl Default for PadScene {
    fn default() -> Self {
        Self::new()
    }
}

impl PadScene {
    /// Meaning nothing, generation 0, the default hold time.
    #[must_use]
    pub fn new() -> Self {
        Self(Arc::new(SceneWords {
            word: AtomicU64::new(0),
            since: AtomicI64::new(i64::MIN),
            hold_us: AtomicI64::new(QUIT_HOLD_DEFAULT_US),
        }))
    }

    /// The generation and the meaning now.
    #[must_use]
    pub fn read(&self) -> (u64, PadMeaning) {
        let w = self.0.word.load(Ordering::Acquire);
        (w >> 3, PadMeaning::of(w & 7))
    }

    /// The state means `meaning` from now on: a meaning other than the
    /// current one starts a new generation; the same one carries on (the
    /// loading state, Arrange and Preparing are one). `true` when the
    /// generation moved.
    pub fn enter(&self, meaning: PadMeaning) -> bool {
        self.enter_at(meaning, TimeUs(i64::MIN))
    }

    /// [`enter`](Self::enter) at `at` on the presentation clock: the
    /// boundary of the new generation. A press or release received before
    /// it belongs to the state before, whenever the input thread takes it.
    /// One writer (the game thread, under its controls' lock).
    pub fn enter_at(&self, meaning: PadMeaning, at: TimeUs) -> bool {
        let w = self.0.word.load(Ordering::Acquire);
        if PadMeaning::of(w & 7) == meaning {
            return false;
        }
        self.next(w, meaning, at);
        true
    }

    /// The generation after word `w`'s, meaning `meaning` from boundary
    /// `at`: the boundary written before the word.
    fn next(&self, w: u64, meaning: PadMeaning, at: TimeUs) {
        self.0.since.store(at.0, Ordering::Release);
        self.0.word.store(
            (((w >> 3).wrapping_add(1)) << 3) | meaning.code(),
            Ordering::Release,
        );
    }

    /// A new generation of `meaning` with its boundary at `at`, when
    /// `meaning` is the meaning now: the boundary moved within one state
    /// (the decision screen's leave time a takeover moves): a press held
    /// now is counted again against `at` ([`PadHold::sync`]), and a post
    /// decided before it is the generation before's. `true` when the
    /// generation moved; nothing under another meaning.
    pub fn renew_at(&self, meaning: PadMeaning, at: TimeUs) -> bool {
        let w = self.0.word.load(Ordering::Acquire);
        if PadMeaning::of(w & 7) != meaning {
            return false;
        }
        self.next(w, meaning, at);
        true
    }

    /// The meaning now and the boundary its generation was entered at,
    /// `None` when it was entered without one.
    #[must_use]
    #[cfg(feature = "dev-tools")]
    pub fn read_since(&self) -> (PadMeaning, Option<TimeUs>) {
        let (w, since) = self.read_word();
        (
            PadMeaning::of(w & 7),
            (since.0 != i64::MIN).then_some(since),
        )
    }

    /// The word and the boundary of its generation, read together: the
    /// boundary is written before the word, so a word read twice around it
    /// has its own boundary or a later one, which only treats more input
    /// as the state's before.
    fn read_word(&self) -> (u64, TimeUs) {
        let mut w = self.0.word.load(Ordering::Acquire);
        let mut since = self.0.since.load(Ordering::Acquire);
        for _ in 0..4 {
            let again = self.0.word.load(Ordering::Acquire);
            if again == w {
                break;
            }
            w = again;
            since = self.0.since.load(Ordering::Acquire);
        }
        (w, TimeUs(since))
    }

    /// Sets the quit hold time, µs; holds armed before keep their
    /// deadline.
    pub fn set_hold(&self, us: i64) {
        self.0.hold_us.store(us, Ordering::Release);
    }

    /// The quit hold time, µs.
    #[must_use]
    pub fn hold(&self) -> i64 {
        self.0.hold_us.load(Ordering::Acquire)
    }
}

/// START's and SELECT's role indices.
pub const START: usize = 0;
/// See [`START`].
pub const SELECT: usize = 1;

/// One role's state within the current generation.
#[derive(Clone, Copy, Debug, Default)]
struct Role {
    /// Held now, by any device that reaches the tap.
    held: bool,
    /// Pressed afresh, while focused and in the foreground, and not used
    /// up by a post: its receive time, which counts only at or after the
    /// generation's boundary ([`PadHold::counted`]). `None` for a key held
    /// into a new meaning, across a focus loss or an ownership change.
    fresh: Option<TimeUs>,
    /// The other role was held at some time while this one was.
    spoiled: bool,
}

/// The hold and the single presses (design.md "Controller Play Loop"):
/// pure state, fed by the adjustment tap.
#[derive(Debug)]
pub struct PadHold {
    scene: Option<PadScene>,
    /// The scene's word as last read.
    word: u64,
    /// When its generation began: input received before it is the state
    /// before's.
    since: TimeUs,
    roles: [Role; 2],
    /// The hold's deadline, while both are held afresh where the hold has
    /// a meaning.
    deadline: Option<TimeUs>,
    /// The earlier of the hold's two presses, while it is armed.
    first: TimeUs,
    /// What was decided and not taken yet.
    post: Option<PadPost>,
}

impl Default for PadHold {
    fn default() -> Self {
        Self::new()
    }
}

impl PadHold {
    /// Nothing held, no scene: nothing is ever posted until one is set.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            scene: None,
            word: 0,
            since: TimeUs(i64::MIN),
            roles: [Role {
                held: false,
                fresh: None,
                spoiled: false,
            }; 2],
            deadline: None,
            first: TimeUs(i64::MIN),
            post: None,
        }
    }

    /// Reads the meanings and the hold time from `scene` from now on; a
    /// key held now is held into it.
    pub fn set_scene(&mut self, scene: PadScene) {
        (self.word, self.since) = scene.read_word();
        self.scene = Some(scene);
        self.interrupt();
    }

    /// The generation and the meaning last read.
    fn meaning(&self) -> (u64, PadMeaning) {
        (self.word >> 3, PadMeaning::of(self.word & 7))
    }

    /// Reads the scene: a new generation of another meaning ends the hold
    /// with nothing posted and leaves the keys held now without effect
    /// until pressed again. One of the same meaning only moved its
    /// boundary (the decision screen's leave time a takeover moves): the
    /// keys held now keep their presses, each counted again against the
    /// new boundary, so a press received at or after it still counts and
    /// one before it does not.
    pub fn sync(&mut self) {
        let Some(scene) = &self.scene else {
            return;
        };
        let (word, since) = scene.read_word();
        if word != self.word {
            let same = word & 7 == self.word & 7;
            self.word = word;
            self.since = since;
            if same {
                self.arm();
            } else {
                self.interrupt();
            }
        }
    }

    /// `role`'s fresh press, if it was received at or after the current
    /// generation's boundary.
    const fn counted(&self, role: Role) -> Option<TimeUs> {
        match role.fresh {
            Some(at) if at.0 >= self.since.0 => Some(at),
            _ => None,
        }
    }

    /// The hold ends with nothing posted and every key held now needs a
    /// release and a fresh press: a focus loss, an ownership change, a new
    /// generation.
    pub fn interrupt(&mut self) {
        self.deadline = None;
        for r in &mut self.roles {
            r.fresh = None;
        }
    }

    /// Role `role` ([`START`] or [`SELECT`]) went down at `at`, from no
    /// device holding it; `fresh` unless the press came in the background
    /// or with focus away. A press received before the current
    /// generation's boundary is the state before's: held into this one.
    pub fn press(&mut self, role: usize, at: TimeUs, fresh: bool) {
        self.sync();
        let other = role ^ 1;
        let other_held = self.roles.get(other).is_some_and(|r| r.held);
        if let Some(r) = self.roles.get_mut(role) {
            r.held = true;
            r.fresh = fresh.then_some(at);
            r.spoiled = other_held;
        }
        if other_held && let Some(o) = self.roles.get_mut(other) {
            o.spoiled = true;
        }
        self.arm();
    }

    /// Arms the deadline once both are held afresh, from the later press,
    /// where the hold has a meaning; where both pressed together have one,
    /// posts it at once instead, and both then need fresh presses.
    fn arm(&mut self) {
        let [ra, rb] = self.roles;
        let (a, b) = (self.counted(ra), self.counted(rb));
        let (generation, meaning) = self.meaning();
        if let (Some(x), Some(y), Some(command)) = (a, b, meaning.both()) {
            self.deadline = None;
            for r in &mut self.roles {
                r.fresh = None;
            }
            self.post = Some(PadPost {
                command,
                generation,
                at: TimeUs(x.0.max(y.0)),
                first: TimeUs(x.0.min(y.0)),
            });
            return;
        }
        let hold = self
            .scene
            .as_ref()
            .map_or(QUIT_HOLD_DEFAULT_US, PadScene::hold);
        self.deadline = match (a, b) {
            (Some(x), Some(y)) if self.meaning().1.held().is_some() => {
                self.first = TimeUs(x.0.min(y.0));
                Some(TimeUs(x.0.max(y.0).saturating_add(hold)))
            }
            _ => None,
        };
    }

    /// Role `role` went up at `at`, no device holding it any more: a hold
    /// whose deadline the release reached posts first (the input thread
    /// may take the release before the wake its deadline asked for), then
    /// the hold ends, and a fresh press of it alone posts its meaning.
    pub fn release(&mut self, role: usize, at: TimeUs) {
        self.sync();
        // Firing clears both presses, so the release posts nothing more.
        self.fire(at);
        self.deadline = None;
        let (generation, meaning) = self.meaning();
        let Some(&held) = self.roles.get(role) else {
            return;
        };
        let alone = self.counted(held).filter(|_| !held.spoiled);
        if let Some(r) = self.roles.get_mut(role) {
            *r = Role::default();
        }
        if let (Some(first), Some(command)) = (alone, meaning.alone()) {
            self.post = Some(PadPost {
                command,
                generation,
                at,
                first,
            });
        }
    }

    /// Whether each role is held, as the tap counts its holders now: a
    /// role whose level changed without a press or release of its own
    /// (a recount) is no fresh press.
    pub fn levels(&mut self, held: [bool; 2]) {
        for (r, h) in self.roles.iter_mut().zip(held) {
            if r.held != h {
                *r = Role {
                    held: h,
                    fresh: None,
                    spoiled: false,
                };
            }
        }
        self.arm();
    }

    /// The hold's deadline on the presentation clock, if armed.
    #[must_use]
    pub const fn due(&self) -> Option<TimeUs> {
        self.deadline
    }

    /// The decision at `now`: the hold's quit once its deadline has
    /// passed, stamped with the deadline (both keys then need fresh
    /// presses), else a single press's post, taken.
    pub fn take(&mut self, now: TimeUs) -> Option<PadPost> {
        self.sync();
        self.fire(now);
        self.post.take()
    }

    /// Posts the hold's quit, stamped with its deadline, once `now` has
    /// reached it; both keys then need fresh presses.
    fn fire(&mut self, now: TimeUs) {
        let Some(d) = self.deadline.filter(|&d| d <= now) else {
            return;
        };
        self.deadline = None;
        for r in &mut self.roles {
            r.fresh = None;
        }
        let (generation, meaning) = self.meaning();
        if let Some(command) = meaning.held() {
            self.post = Some(PadPost {
                command,
                generation,
                at: d,
                first: self.first,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(us: i64) -> TimeUs {
        TimeUs(us)
    }

    fn hold_in(meaning: PadMeaning) -> (PadScene, PadHold) {
        let scene = PadScene::new();
        scene.enter(meaning);
        let mut pad = PadHold::new();
        pad.set_scene(scene.clone());
        (scene, pad)
    }

    fn quit(generation: u64, at: i64, first: i64) -> Option<PadPost> {
        Some(PadPost {
            command: PadCommand::Quit,
            generation,
            at: t(at),
            first: t(first),
        })
    }

    /// The table's "both held" column: a quit where the quit key acts, at
    /// the later press plus the hold time, and nothing in Closing or where
    /// START and SELECT have no play-loop meaning.
    #[test]
    fn both_held_quits_where_the_table_says() {
        for (meaning, posts) in [
            (PadMeaning::Leave, true),
            (PadMeaning::Play, true),
            (PadMeaning::Tail, true),
            (PadMeaning::Closing, false),
            (PadMeaning::None, false),
        ] {
            let (scene, mut pad) = hold_in(meaning);
            let generation = scene.read().0;
            pad.press(START, t(100), true);
            pad.press(SELECT, t(400), true);
            let due = pad.due();
            assert_eq!(due.is_some(), posts, "{meaning:?}");
            assert_eq!(
                pad.take(t(1_000_399)),
                None,
                "{meaning:?}: before the deadline"
            );
            let expected = posts.then(|| quit(generation, 1_000_400, 100)).flatten();
            assert_eq!(pad.take(t(1_000_400)), expected, "{meaning:?}");
            assert_eq!(pad.take(t(5_000_000)), None, "{meaning:?}: one quit");
        }
    }

    /// The hold is counted from the later of the two presses, whichever
    /// came first, and with the configured time.
    #[test]
    fn the_hold_is_measured_from_the_later_press() {
        let (scene, mut pad) = hold_in(PadMeaning::Play);
        scene.set_hold(200_000);
        pad.press(SELECT, t(1_000), true);
        pad.press(START, t(50_000), true);
        assert_eq!(pad.due(), Some(t(250_000)));
        assert_eq!(pad.take(t(249_999)), None);
        assert_eq!(pad.take(t(250_000)), quit(scene.read().0, 250_000, 1_000));
    }

    /// A release before the deadline posts nothing, and neither key's
    /// release alone posts anything after both were down, even where one
    /// alone has a meaning.
    #[test]
    fn a_release_before_the_deadline_posts_nothing() {
        for meaning in [PadMeaning::Play, PadMeaning::Tail, PadMeaning::Closing] {
            let (_, mut pad) = hold_in(meaning);
            pad.press(START, t(0), true);
            pad.press(SELECT, t(10), true);
            pad.release(SELECT, t(500_000));
            assert_eq!(pad.due(), None);
            assert_eq!(pad.take(t(2_000_000)), None, "{meaning:?}");
            pad.release(START, t(600_000));
            assert_eq!(pad.take(t(2_000_000)), None, "{meaning:?}");
        }
    }

    /// The table's "alone" column: Closing retries, the tail skips, at the
    /// release's receive time; elsewhere one alone posts nothing.
    #[test]
    fn one_alone_acts_at_its_release_where_the_table_says() {
        for (meaning, posts) in [
            (PadMeaning::Closing, Some(PadCommand::Retry)),
            (PadMeaning::Tail, Some(PadCommand::Quit)),
            (PadMeaning::Play, None),
            (PadMeaning::Leave, None),
            (PadMeaning::None, None),
            (PadMeaning::Decision, None),
        ] {
            for role in [START, SELECT] {
                let (scene, mut pad) = hold_in(meaning);
                pad.press(role, t(10), true);
                assert_eq!(pad.take(t(20)), None, "nothing at the press");
                pad.release(role, t(30));
                let expected = posts.map(|command| PadPost {
                    command,
                    generation: scene.read().0,
                    at: t(30),
                    first: t(10),
                });
                assert_eq!(pad.take(t(40)), expected, "{meaning:?} {role}");
            }
        }
    }

    /// Pressing START and then SELECT to hold never takes the first press
    /// alone, whichever is released first, and neither does the second.
    #[test]
    fn start_then_select_never_takes_the_first_press_alone() {
        for first_up in [START, SELECT] {
            let (_, mut pad) = hold_in(PadMeaning::Closing);
            pad.press(START, t(0), true);
            pad.press(SELECT, t(10), true);
            pad.release(first_up, t(20));
            pad.release(first_up ^ 1, t(30));
            assert_eq!(pad.take(t(40)), None, "{first_up}");
        }
    }

    /// A key held into the state does nothing when released there: the
    /// meaning's change leaves it without a fresh press.
    #[test]
    fn a_key_held_into_closing_does_nothing_on_release() {
        let (scene, mut pad) = hold_in(PadMeaning::Play);
        pad.press(START, t(0), true);
        assert!(scene.enter(PadMeaning::Closing));
        pad.release(START, t(50));
        assert_eq!(pad.take(t(60)), None);
        // Pressed afresh in Closing, it retries.
        pad.press(START, t(70), true);
        pad.release(START, t(80));
        assert_eq!(pad.take(t(90)).map(|p| p.command), Some(PadCommand::Retry));
    }

    /// A change of meaning ends a hold with nothing posted, and the keys
    /// need fresh presses in the new state; the loading state, Arrange and
    /// Preparing are one meaning, so a hold carries through them.
    #[test]
    fn a_state_change_ends_the_hold_silently() {
        let (scene, mut pad) = hold_in(PadMeaning::Leave);
        pad.press(START, t(0), true);
        pad.press(SELECT, t(0), true);
        assert!(!scene.enter(PadMeaning::Leave), "Arrange after loading");
        assert_eq!(pad.take(t(500_000)), None);
        assert!(pad.due().is_some(), "carried");
        assert!(scene.enter(PadMeaning::Play), "recording opens");
        assert_eq!(pad.take(t(2_000_000)), None);
        assert_eq!(pad.due(), None);
        // Both still held: re-pressing one is not enough.
        pad.release(SELECT, t(2_100_000));
        pad.press(SELECT, t(2_200_000), true);
        assert_eq!(pad.due(), None);
        pad.release(START, t(2_300_000));
        pad.press(START, t(2_400_000), true);
        assert_eq!(pad.due(), Some(t(3_400_000)));
    }

    /// A focus loss or a device's removal (an interruption, or a level
    /// recount) ends a hold with nothing posted.
    #[test]
    fn focus_loss_and_removal_end_the_hold_silently() {
        let (_, mut pad) = hold_in(PadMeaning::Play);
        pad.press(START, t(0), true);
        pad.press(SELECT, t(0), true);
        pad.interrupt();
        assert_eq!(pad.take(t(5_000_000)), None);

        let (_, mut pad) = hold_in(PadMeaning::Play);
        pad.press(START, t(0), true);
        pad.press(SELECT, t(0), true);
        // The device holding SELECT is removed: its role drops.
        pad.levels([true, false]);
        assert_eq!(pad.due(), None);
        assert_eq!(pad.take(t(5_000_000)), None);
    }

    /// A press with focus away or in the background is no fresh press.
    #[test]
    fn a_background_press_is_not_fresh() {
        let (_, mut pad) = hold_in(PadMeaning::Tail);
        pad.press(START, t(0), false);
        pad.release(START, t(10));
        assert_eq!(pad.take(t(20)), None);
        pad.press(START, t(30), true);
        pad.press(SELECT, t(30), false);
        assert_eq!(pad.due(), None);
    }

    /// After the hold posts, both keys need fresh presses for another.
    #[test]
    fn after_a_quit_both_need_fresh_presses() {
        let (_, mut pad) = hold_in(PadMeaning::Tail);
        pad.press(START, t(0), true);
        pad.press(SELECT, t(0), true);
        assert!(pad.take(t(1_000_000)).is_some());
        pad.release(SELECT, t(1_100_000));
        assert_eq!(pad.take(t(1_100_001)), None, "spoiled");
        pad.press(SELECT, t(1_200_000), true);
        assert_eq!(pad.due(), None);
    }

    /// A release the input thread takes before the wake its deadline asked
    /// for (a late timer wake drains the release first) keeps a hold it
    /// reached: one just before the deadline posts nothing, one at it or
    /// after it posts the quit stamped with the deadline, with no take in
    /// between.
    #[test]
    fn a_release_at_or_after_the_deadline_keeps_the_hold() {
        for (release, posts) in [(999_999, false), (1_000_000, true), (1_250_000, true)] {
            for role in [START, SELECT] {
                let (scene, mut pad) = hold_in(PadMeaning::Play);
                pad.press(START, t(0), true);
                pad.press(SELECT, t(0), true);
                pad.release(role, t(release));
                let expected = posts.then(|| quit(scene.read().0, 1_000_000, 0)).flatten();
                assert_eq!(pad.take(t(release)), expected, "{release} {role}");
                pad.release(role ^ 1, t(release + 1));
                assert_eq!(pad.take(t(3_000_000)), None, "{release} {role}: one quit");
            }
        }
        // In the tail, where one alone skips too, a release past the
        // deadline posts the hold's quit once, never a second single one.
        let (scene, mut pad) = hold_in(PadMeaning::Tail);
        pad.press(START, t(0), true);
        pad.press(SELECT, t(0), true);
        pad.release(SELECT, t(1_100_000));
        assert_eq!(pad.take(t(1_100_000)), quit(scene.read().0, 1_000_000, 0));
        pad.release(START, t(1_200_000));
        assert_eq!(pad.take(t(1_200_000)), None);
    }

    /// On the decision screen both pressed together cancel at once, at the
    /// later press, with no hold and nothing at a release; a press from
    /// before its boundary (the leave time) is held into it and needs a
    /// fresh press; one alone posts nothing.
    #[test]
    fn both_pressed_together_cancel_the_decision_screen() {
        let scene = PadScene::new();
        assert!(scene.enter_at(PadMeaning::Decision, t(1_000)));
        let mut pad = PadHold::new();
        pad.set_scene(scene.clone());
        let generation = scene.read().0;
        pad.press(START, t(900), true);
        pad.press(SELECT, t(1_100), true);
        assert_eq!(pad.take(t(1_200)), None, "START from before the leave time");
        pad.release(START, t(1_300));
        assert_eq!(pad.take(t(1_300)), None);
        pad.press(START, t(1_400), true);
        assert_eq!(pad.due(), None, "no hold");
        assert_eq!(pad.take(t(1_400)), quit(generation, 1_400, 1_100));
        pad.release(START, t(1_500));
        pad.release(SELECT, t(1_600));
        assert_eq!(pad.take(t(1_700)), None, "one cancel");
        pad.press(SELECT, t(1_800), true);
        pad.release(SELECT, t(1_900));
        assert_eq!(pad.take(t(2_000)), None, "one alone");
    }

    /// A boundary renewed within the decision screen (a takeover's leave
    /// time) is the one both presses are judged against: a press from
    /// before it is held into the new generation, whichever side of the
    /// old boundary it fell on, and a press at it is fresh; under another
    /// meaning nothing is renewed.
    #[test]
    fn a_renewed_boundary_judges_both_presses() {
        let scene = PadScene::new();
        assert!(scene.enter_at(PadMeaning::Decision, t(500)));
        let mut pad = PadHold::new();
        pad.set_scene(scene.clone());
        // START past the skin's leave time, before the takeover's.
        pad.press(START, t(600), true);
        assert!(scene.renew_at(PadMeaning::Decision, t(1_500)));
        let generation = scene.read().0;
        pad.press(SELECT, t(1_600), true);
        assert_eq!(
            pad.take(t(1_600)),
            None,
            "START from before the leave time in force"
        );
        pad.release(START, t(1_700));
        pad.press(START, t(1_800), true);
        assert_eq!(pad.take(t(1_800)), quit(generation, 1_800, 1_600));
        // Moved earlier: a press past the new boundary is fresh even
        // though the old one was later.
        let scene = PadScene::new();
        assert!(scene.enter_at(PadMeaning::Decision, t(3_000)));
        let mut pad = PadHold::new();
        pad.set_scene(scene.clone());
        assert!(scene.renew_at(PadMeaning::Decision, t(1_500)));
        let generation = scene.read().0;
        pad.press(START, t(1_499), true);
        pad.release(START, t(1_499));
        pad.press(START, t(1_500), true);
        pad.press(SELECT, t(2_000), true);
        assert_eq!(pad.take(t(2_000)), quit(generation, 2_000, 1_500));
        assert!(
            !scene.renew_at(PadMeaning::Play, t(5_000)),
            "another meaning"
        );
        assert_eq!(scene.read().0, generation);
    }

    /// A press held across the boundary's move within one meaning is
    /// counted again against the new boundary: received at or after it, it
    /// counts with a press on the other side of the move (moved later or
    /// earlier); received before it, it does not.
    #[test]
    fn a_press_held_across_a_renewed_boundary_is_counted_again() {
        for (old, start, counts) in [
            (500, 1_550, true),
            (500, 1_499, false),
            (2_000, 1_550, true),
            (2_000, 1_499, false),
        ] {
            let scene = PadScene::new();
            assert!(scene.enter_at(PadMeaning::Decision, t(old)));
            let mut pad = PadHold::new();
            pad.set_scene(scene.clone());
            pad.press(START, t(start), true);
            assert!(scene.renew_at(PadMeaning::Decision, t(1_500)));
            let generation = scene.read().0;
            pad.press(SELECT, t(1_600), true);
            let expected = counts.then(|| quit(generation, 1_600, start)).flatten();
            assert_eq!(pad.take(t(1_600)), expected, "{old} {start}");
        }
        // Both held before the move, the earlier boundary counts them at
        // the next look, as one cancel.
        let scene = PadScene::new();
        assert!(scene.enter_at(PadMeaning::Decision, t(2_000)));
        let mut pad = PadHold::new();
        pad.set_scene(scene.clone());
        pad.press(START, t(1_550), true);
        pad.press(SELECT, t(1_600), true);
        assert_eq!(pad.take(t(1_600)), None, "before the old boundary");
        assert!(scene.renew_at(PadMeaning::Decision, t(1_500)));
        assert_eq!(pad.take(t(1_700)), quit(scene.read().0, 1_600, 1_550));
        assert_eq!(pad.take(t(1_800)), None, "one cancel");
    }

    /// A press received before the new state's boundary but taken after
    /// the game thread entered it belongs to the state before: it is held
    /// into the new one and acts not at its release; one received after
    /// the boundary is fresh.
    #[test]
    fn a_press_received_before_the_boundary_is_held_into_the_state() {
        let (scene, mut pad) = hold_in(PadMeaning::Play);
        assert!(scene.enter_at(PadMeaning::Closing, t(100)));
        pad.press(START, t(50), true);
        pad.release(START, t(150));
        assert_eq!(pad.take(t(160)), None, "received before Closing");
        pad.press(START, t(200), true);
        pad.release(START, t(250));
        assert_eq!(pad.take(t(260)).map(|p| p.command), Some(PadCommand::Retry));
        // The same for a hold: a press from before the boundary arms none.
        let (scene, mut pad) = hold_in(PadMeaning::Leave);
        assert!(scene.enter_at(PadMeaning::Play, t(1_000)));
        pad.press(START, t(900), true);
        pad.press(SELECT, t(1_100), true);
        assert_eq!(pad.due(), None);
    }
}
