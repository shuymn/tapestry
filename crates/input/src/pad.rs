#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use bms_model::TimeUs;

pub const QUIT_HOLD_DEFAULT_US: i64 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadMeaning {
    None,
    Decision,
    Leave,
    Play,
    Closing,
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

    #[must_use]
    pub const fn held(self) -> Option<PadCommand> {
        match self {
            Self::Leave | Self::Play | Self::Tail => Some(PadCommand::Quit),
            Self::None | Self::Closing | Self::Decision => None,
        }
    }

    #[must_use]
    pub const fn alone(self) -> Option<PadCommand> {
        match self {
            Self::Closing => Some(PadCommand::Retry),
            Self::Tail => Some(PadCommand::Quit),
            Self::None | Self::Leave | Self::Play | Self::Decision => None,
        }
    }

    #[must_use]
    pub const fn both(self) -> Option<PadCommand> {
        match self {
            Self::Decision => Some(PadCommand::Quit),
            Self::None | Self::Leave | Self::Play | Self::Closing | Self::Tail => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadCommand {
    Quit,
    Retry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PadPost {
    pub command: PadCommand,
    pub generation: u64,
    pub at: TimeUs,
    pub first: TimeUs,
}

#[derive(Debug)]
struct SceneWords {
    word: AtomicU64,
    since: AtomicI64,
    hold_us: AtomicI64,
}

#[derive(Clone, Debug)]
pub struct PadScene(Arc<SceneWords>);

impl Default for PadScene {
    fn default() -> Self {
        Self::new()
    }
}

impl PadScene {
    #[must_use]
    pub fn new() -> Self {
        Self(Arc::new(SceneWords {
            word: AtomicU64::new(0),
            since: AtomicI64::new(i64::MIN),
            hold_us: AtomicI64::new(QUIT_HOLD_DEFAULT_US),
        }))
    }

    #[must_use]
    pub fn read(&self) -> (u64, PadMeaning) {
        let w = self.0.word.load(Ordering::Acquire);
        (w >> 3, PadMeaning::of(w & 7))
    }

    pub fn enter(&self, meaning: PadMeaning) -> bool {
        self.enter_at(meaning, TimeUs(i64::MIN))
    }

    pub fn enter_at(&self, meaning: PadMeaning, at: TimeUs) -> bool {
        let w = self.0.word.load(Ordering::Acquire);
        if PadMeaning::of(w & 7) == meaning {
            return false;
        }
        self.next(w, meaning, at);
        true
    }

    fn next(&self, w: u64, meaning: PadMeaning, at: TimeUs) {
        self.0.since.store(at.0, Ordering::Release);
        self.0.word.store(
            (((w >> 3).wrapping_add(1)) << 3) | meaning.code(),
            Ordering::Release,
        );
    }

    pub fn renew_at(&self, meaning: PadMeaning, at: TimeUs) -> bool {
        let w = self.0.word.load(Ordering::Acquire);
        if PadMeaning::of(w & 7) != meaning {
            return false;
        }
        self.next(w, meaning, at);
        true
    }

    #[must_use]
    #[cfg(feature = "dev-tools")]
    pub fn read_since(&self) -> (PadMeaning, Option<TimeUs>) {
        let (w, since) = self.read_word();
        (
            PadMeaning::of(w & 7),
            (since.0 != i64::MIN).then_some(since),
        )
    }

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

    pub fn set_hold(&self, us: i64) {
        self.0.hold_us.store(us, Ordering::Release);
    }

    #[must_use]
    pub fn hold(&self) -> i64 {
        self.0.hold_us.load(Ordering::Acquire)
    }
}

pub const START: usize = 0;
pub const SELECT: usize = 1;

#[derive(Clone, Copy, Debug, Default)]
struct Role {
    held: bool,
    fresh: Option<TimeUs>,
    spoiled: bool,
}

#[derive(Debug)]
pub struct PadHold {
    scene: Option<PadScene>,
    word: u64,
    since: TimeUs,
    roles: [Role; 2],
    deadline: Option<TimeUs>,
    first: TimeUs,
    post: Option<PadPost>,
}

impl Default for PadHold {
    fn default() -> Self {
        Self::new()
    }
}

impl PadHold {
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

    pub fn set_scene(&mut self, scene: PadScene) {
        (self.word, self.since) = scene.read_word();
        self.scene = Some(scene);
        self.interrupt();
    }

    fn meaning(&self) -> (u64, PadMeaning) {
        (self.word >> 3, PadMeaning::of(self.word & 7))
    }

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

    const fn counted(&self, role: Role) -> Option<TimeUs> {
        match role.fresh {
            Some(at) if at.0 >= self.since.0 => Some(at),
            _ => None,
        }
    }

    pub fn interrupt(&mut self) {
        self.deadline = None;
        for r in &mut self.roles {
            r.fresh = None;
        }
    }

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

    pub fn release(&mut self, role: usize, at: TimeUs) {
        self.sync();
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

    #[must_use]
    pub const fn due(&self) -> Option<TimeUs> {
        self.deadline
    }

    pub fn take(&mut self, now: TimeUs) -> Option<PadPost> {
        self.sync();
        self.fire(now);
        self.post.take()
    }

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

    #[test]
    fn a_key_held_into_closing_does_nothing_on_release() {
        let (scene, mut pad) = hold_in(PadMeaning::Play);
        pad.press(START, t(0), true);
        assert!(scene.enter(PadMeaning::Closing));
        pad.release(START, t(50));
        assert_eq!(pad.take(t(60)), None);
        pad.press(START, t(70), true);
        pad.release(START, t(80));
        assert_eq!(pad.take(t(90)).map(|p| p.command), Some(PadCommand::Retry));
    }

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
        pad.release(SELECT, t(2_100_000));
        pad.press(SELECT, t(2_200_000), true);
        assert_eq!(pad.due(), None);
        pad.release(START, t(2_300_000));
        pad.press(START, t(2_400_000), true);
        assert_eq!(pad.due(), Some(t(3_400_000)));
    }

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
        pad.levels([true, false]);
        assert_eq!(pad.due(), None);
        assert_eq!(pad.take(t(5_000_000)), None);
    }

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
        let (scene, mut pad) = hold_in(PadMeaning::Tail);
        pad.press(START, t(0), true);
        pad.press(SELECT, t(0), true);
        pad.release(SELECT, t(1_100_000));
        assert_eq!(pad.take(t(1_100_000)), quit(scene.read().0, 1_000_000, 0));
        pad.release(START, t(1_200_000));
        assert_eq!(pad.take(t(1_200_000)), None);
    }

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

    #[test]
    fn a_renewed_boundary_judges_both_presses() {
        let scene = PadScene::new();
        assert!(scene.enter_at(PadMeaning::Decision, t(500)));
        let mut pad = PadHold::new();
        pad.set_scene(scene.clone());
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
        let (scene, mut pad) = hold_in(PadMeaning::Leave);
        assert!(scene.enter_at(PadMeaning::Play, t(1_000)));
        pad.press(START, t(900), true);
        pad.press(SELECT, t(1_100), true);
        assert_eq!(pad.due(), None);
    }
}
