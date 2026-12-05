//! The menus' shared input (design.md "Input", "Menu input"): the window's
//! keys and the controller's menu events, read only by the screen that owns
//! them: selection, a result or the practice page.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use game::{MenuCommand, PracticeInput};

use crate::practice_page::{practice_event, practice_key};
use crate::select::{MenuInput, MenuQueue, result_event, result_key};

/// The controller's menu events from the input thread, shared by the select
/// screen, the result screen and the practice page.
#[derive(Default)]
pub struct Pad {
    /// Its queue; none without a configured controller.
    pub receiver: Option<input::MenuReceiver>,
    /// The events its queue dropped, as last reported.
    pub dropped: u64,
}

impl Pad {
    /// Takes the next event.
    pub fn pop(&mut self) -> Option<input::MenuEvent> {
        self.receiver.as_mut()?.pop()
    }

    /// Takes the next event with its panel, the ingress word it was sent
    /// under and the time it was observed
    /// ([`input::MenuReceiver::pop_stamped`]).
    pub fn pop_stamped(
        &mut self,
    ) -> Option<(
        input::MenuEvent,
        Option<usize>,
        input::Ingress,
        bms_model::TimeUs,
    )> {
        self.receiver.as_mut()?.pop_stamped()
    }

    /// Drops what is queued.
    pub fn clear(&mut self) {
        while self.pop().is_some() {}
    }

    /// The events the full queue dropped since the last report or
    /// settlement: what the screen reading it reports as its own.
    pub fn unreported(&self) -> u64 {
        self.receiver
            .as_ref()
            .map_or(0, |pad| pad.dropped().saturating_sub(self.dropped))
    }

    /// Reports events the full queue dropped since the last report.
    pub fn report_dropped(&mut self, screen: &str) {
        let dropped = self.unreported();
        if dropped > 0 {
            let line =
                format!("{screen}: {dropped} controller menu events dropped, their queue was full");
            eprintln!("{line}");
            log::warn!("{line}");
            self.dropped += dropped;
        }
    }

    /// The events dropped so far are no screen's to report: they were
    /// dropped while no screen read the queue.
    pub fn settle(&mut self) {
        if let Some(pad) = &self.receiver {
            self.dropped = pad.dropped();
        }
    }

    /// Events observed at or before `at` are refused from now on, and not
    /// counted ([`input::MenuReceiver::refuse_until`]).
    fn refuse_until(&self, at: bms_model::TimeUs) {
        if let Some(pad) = &self.receiver {
            pad.refuse_until(at);
        }
    }

    /// Drops the queued events observed at or before `at`.
    fn drop_until(&mut self, at: bms_model::TimeUs) {
        if let Some(pad) = &mut self.receiver {
            pad.drop_until(at);
        }
    }
}

/// Which screen reads the menus' queues.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Owner {
    /// None: a play, or loading.
    #[default]
    None,
    /// The select screen.
    Select,
    /// A result.
    Result,
    /// The practice page.
    Practice,
}

/// The menus' input (design.md "Input"): the window's keys and the
/// controller's menu events, read only by their owner, so no screen takes
/// another's input.
pub struct ResultInput {
    /// What the window hands the menus.
    pub menu: Arc<MenuQueue>,
    /// The controller's menu events.
    pub pad: Pad,
    /// Which screen reads them.
    owner: Owner,
    /// A full play's fade phase's takeover, for the result after it, on
    /// the clock, `i64::MIN` for none: what the window or the controller
    /// observed by it is the phase's, dropped wherever and however late it
    /// is taken ([`take`](Self::take)). Shared with the controls'
    /// commands ([`sharing`](Self::sharing)), so one watermark classifies
    /// all of the result's input.
    takeover: Arc<AtomicI64>,
    /// A fade phase's save's end, on the clock, `i64::MIN` before it
    /// ([`fade_saved`](Self::fade_saved)).
    saved: i64,
}

impl ResultInput {
    /// Input with nothing queued, no controller, and no owner.
    pub fn new(menu: Arc<MenuQueue>, pad: Option<input::MenuReceiver>) -> Self {
        Self {
            menu,
            pad: Pad {
                receiver: pad,
                dropped: 0,
            },
            owner: Owner::None,
            takeover: Arc::new(AtomicI64::new(i64::MIN)),
            saved: i64::MIN,
        }
    }

    /// This input with the controls' watermark `mark`
    /// ([`crate::controls::Controls::takeover_mark`]) as its own.
    #[must_use]
    pub fn sharing(mut self, mark: Arc<AtomicI64>) -> Self {
        mark.store(self.takeover.load(Ordering::Acquire), Ordering::Release);
        self.takeover = mark;
        self
    }

    /// Drops everything queued: what arrived while no screen read it
    /// belongs to no screen, and so do the drops its full queues counted
    /// meanwhile, which no screen reports (design.md "Input", Menu input).
    pub fn clear(&mut self) {
        while self.menu.pop().is_some() {}
        self.menu.settle_dropped();
        self.pad.clear();
        self.pad.settle();
    }

    /// Both queues refuse what was observed at or before `at` from now on,
    /// and count none of it as dropped (`TimeUs(i64::MIN)`: nothing).
    fn refuse_until(&self, at: bms_model::TimeUs) {
        self.menu.refuse_until(at);
        self.pad.refuse_until(at);
    }

    /// Which screen reads the queues.
    pub const fn owner(&self) -> Owner {
        self.owner
    }

    /// `owner` takes the queues as a screen is entered, every time: what
    /// was queued, for it or for another, is dropped ([`clear`](Self::clear)).
    pub fn take_over(&mut self, owner: Owner) {
        self.clear();
        self.refuse_until(bms_model::TimeUs(i64::MIN));
        self.owner = owner;
        self.takeover.store(i64::MIN, Ordering::Release);
    }

    /// No screen reads the queues while the launch screen shows (design.md
    /// "Input", Menu input): what was queued is dropped now, and until a
    /// screen takes them over ([`take_over_at`](Self::take_over_at))
    /// everything is refused as it comes and counted nowhere, so nothing
    /// observed meanwhile takes the room of what comes after.
    pub fn withhold(&mut self) {
        self.release();
        self.refuse_until(bms_model::TimeUs(i64::MAX));
    }

    /// `owner` takes the queues over at the clock's reading `now` gives,
    /// after the launch screen ([`withhold`](Self::withhold); design.md
    /// "Input", Menu input), as a full play's result takes them at its fade
    /// phase's end ([`fade_saving`](Self::fade_saving),
    /// [`fade_saved`](Self::fade_saved)): the controller's refusal is lifted
    /// before the reading, so an event observed after it is never refused;
    /// the window's is moved to the reading under its queue's lock
    /// ([`MenuQueue::cut`]), so no input joins or is admitted across it;
    /// then what was observed by it is refused, what was queued of it
    /// dropped, and the drops counted until now, all of it, are no
    /// screen's. What was observed after it is the owner's. The reading.
    pub fn take_over_at(
        &mut self,
        owner: Owner,
        now: impl FnOnce() -> bms_model::TimeUs,
    ) -> bms_model::TimeUs {
        self.pad.refuse_until(bms_model::TimeUs(i64::MIN));
        std::sync::atomic::fence(Ordering::SeqCst);
        let at = self.menu.cut(now);
        self.pad.refuse_until(at);
        self.pad.drop_until(at);
        self.menu.settle_dropped();
        self.pad.settle();
        self.owner = owner;
        self.takeover.store(i64::MIN, Ordering::Release);
        at
    }

    /// A result shows: on entry, what was queued during the play is
    /// dropped; drawn again, it keeps what came since. Whether this was the
    /// entry.
    pub fn enter(&mut self) -> bool {
        if self.owner == Owner::Result {
            return false;
        }
        self.take_over(Owner::Result);
        true
    }

    /// A result shows after a full play's fade phase that ended at
    /// `takeover`: as [`enter`](Self::enter), but what the window and the
    /// controller observed after `takeover` is the result's own, however
    /// late the game took the queues over, and what they observed by it
    /// the phase's, however late it is published: the one check, at each
    /// take (design.md "State Model", ResultPreparing).
    pub fn enter_from(&mut self, takeover: bms_model::TimeUs) -> bool {
        if self.owner == Owner::Result {
            return false;
        }
        self.owner = Owner::Result;
        self.takeover.store(takeover.0, Ordering::Release);
        self.refuse_until(bms_model::TimeUs(i64::MIN));
        true
    }

    /// A full play's fade phase begins: no screen reads the queues until
    /// its result takes them over at its end ([`enter_from`](Self::enter_from)),
    /// so what was queued before, while no screen read them (the loading
    /// state, READY, the play), is dropped now ([`clear`](Self::clear)).
    /// Until the save's end everything is refused as it comes and counted
    /// nowhere: what is observed before it is the phase's, whatever the
    /// takeover turns out to be (design.md "Input", Menu input).
    pub fn fade_began(&mut self) {
        self.clear();
        self.saved = i64::MIN;
        self.refuse_until(bms_model::TimeUs(i64::MAX));
    }

    /// The save has returned and its end is about to be read: nothing is
    /// refused from here until [`fade_saved`](Self::fade_saved), so input
    /// observed after that reading, the result's if the takeover is the
    /// reading, is never refused. What comes meanwhile and is the phase's
    /// is dropped by [`fade_saved`](Self::fade_saved), before the takeover
    /// is published.
    pub fn fade_saving(&mut self) {
        self.refuse_until(bms_model::TimeUs(i64::MIN));
    }

    /// The fade phase's save ended at `saved`, fixing the result's
    /// `takeover` (the later of the deadline and `saved`), before it is
    /// published ([`crate::controls::Controls::mark_takeover_with`]): what
    /// is observed by it is refused from now on, what was queued by it is
    /// dropped, and the drops counted until now, all of input observed by
    /// it, are no screen's, so the published takeover never finds a queue
    /// holding the phase's input.
    pub fn fade_saved(&mut self, takeover: bms_model::TimeUs, saved: bms_model::TimeUs) {
        self.saved = saved.0;
        self.refuse_until(takeover);
        self.menu.drop_until(takeover);
        self.pad.drop_until(takeover);
        self.menu.settle_dropped();
        self.pad.settle();
    }

    /// A command the fade phase took moved its deadline to `at`, which the
    /// takeover follows (the later of `at` and the save's end): input
    /// observed after it is the result's, so only what was observed by it
    /// is refused from now on.
    pub fn fade_skipped(&mut self, at: bms_model::TimeUs) {
        if self.saved != i64::MIN {
            self.refuse_until(bms_model::TimeUs(at.0.max(self.saved)));
        }
    }

    /// The fade phase's takeover the result's input counts from, if the
    /// result followed one ([`enter_from`](Self::enter_from)).
    pub fn takeover(&self) -> Option<bms_model::TimeUs> {
        let at = self.takeover.load(Ordering::Acquire);
        (at != i64::MIN).then_some(bms_model::TimeUs(at))
    }

    /// No screen reads the queues (a play is about to start): what was
    /// queued is dropped now ([`clear`](Self::clear)), and what arrives
    /// meanwhile by the next owner's takeover, or a fade phase's start
    /// ([`fade_began`](Self::fade_began)).
    pub fn release(&mut self) {
        self.clear();
        self.refuse_until(bms_model::TimeUs(i64::MIN));
        self.owner = Owner::None;
        self.takeover.store(i64::MIN, Ordering::Release);
    }

    /// The next result command queued, while a result shows: the
    /// controller's first, then the window's; keys, text and controller
    /// events that mean nothing there are dropped, and so is
    /// what was observed by a fade phase's takeover
    /// ([`enter_from`](Self::enter_from)).
    pub fn take(&mut self) -> Option<MenuCommand> {
        if self.owner != Owner::Result {
            return None;
        }
        let takeover = self.takeover();
        let fresh = |at: bms_model::TimeUs| takeover.is_none_or(|t| at.0 > t.0);
        while let Some((event, _, _, at)) = self.pad.pop_stamped() {
            if fresh(at)
                && let Some(c) = result_event(event)
            {
                return Some(c);
            }
        }
        self.pad.report_dropped("result");
        while let Some(entry) = self.menu.pop_observed() {
            let Some((input, observed)) = entry else {
                continue;
            };
            if observed.is_some_and(|o| !fresh(o.at)) {
                continue;
            }
            if let MenuInput::Key(key) = input
                && let Some(c) = result_key(key)
            {
                return Some(c);
            }
        }
        None
    }

    /// The next practice page input queued, while the page owns the
    /// queues: the controller's first, then the window's; keys and text
    /// that mean nothing there are dropped.
    pub fn take_practice(&mut self) -> Option<PracticeInput> {
        if self.owner != Owner::Practice {
            return None;
        }
        if let Some(event) = self.pad.pop() {
            return Some(practice_event(event));
        }
        self.pad.report_dropped("practice");
        while let Some(input) = self.menu.pop() {
            if let MenuInput::Key(key) = input
                && let Some(i) = practice_key(key)
            {
                return Some(i);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bms_model::TimeUs;
    use game::MenuCommand;

    use super::ResultInput;
    use crate::select::{MenuInput, MenuKey, MenuQueue, Observed};

    /// A result entered after a fade phase keeps the keys the window
    /// observed after the phase's takeover, however late it is entered,
    /// and drops those observed by it, one published after the entry
    /// included (a window thread held between its stamp and its push).
    #[test]
    fn a_result_entered_after_a_fade_keeps_what_came_after_its_takeover() {
        let menu = Arc::new(MenuQueue::default());
        let at = |us| {
            Some(Observed {
                stamp: input::Ingress::INITIAL,
                at: TimeUs(us),
            })
        };
        menu.push_stamped(MenuInput::Key(MenuKey::Up), at(490));
        menu.push_stamped(MenuInput::Key(MenuKey::Up), at(500));
        menu.push_stamped(MenuInput::Key(MenuKey::Down), at(505));
        let mut input = ResultInput::new(Arc::clone(&menu), None);
        // Stamped by the window before the takeover, pushed after the
        // entry.
        let held = at(495);
        assert!(input.enter_from(TimeUs(500)));
        assert_eq!(input.takeover(), Some(TimeUs(500)));
        menu.push_stamped(MenuInput::Key(MenuKey::Up), held);
        menu.push_stamped(MenuInput::Key(MenuKey::Up), at(506));
        assert_eq!(input.take(), Some(MenuCommand::NextPreset));
        assert_eq!(input.take(), Some(MenuCommand::PrevPreset));
        assert_eq!(input.take(), None);
        // Entered again, it keeps what came since; another owner's entry
        // ends the watermark.
        menu.push_stamped(MenuInput::Key(MenuKey::Down), at(507));
        assert!(!input.enter_from(TimeUs(600)));
        assert_eq!(input.take(), Some(MenuCommand::NextPreset));
        input.release();
        assert_eq!(input.takeover(), None);
    }

    /// A controller whose keys 1 to 7 send their menu events, active, and
    /// the receiver of its menu queue.
    fn controller() -> (input::SourceSet, input::MenuReceiver) {
        use eval::ControlId;
        use input::hid::HidProduct;
        use input::{
            DeviceId, DeviceKind, MenuAction, MenuBindings, MenuEvent, SourceConfig, SourceSet,
        };
        let product = HidProduct {
            vendor_id: 1,
            product_id: 2,
            interface: None,
        };
        let (tap, receiver) = input::menu_queue(MenuBindings {
            product,
            controls: (1u8..=7)
                .map(|n| {
                    (
                        ControlId(u32::from(n)),
                        MenuAction::Press(MenuEvent::Key(n)),
                    )
                })
                .collect(),
            step: 2,
            relative: None,
            wrap: None,
        });
        let mut set = SourceSet::new(SourceConfig {
            max_devices: 1,
            max_sources: 1,
            max_held: 4,
            queue_capacity: 8,
            max_arrivals: 1,
        })
        .unwrap();
        set.connect(DeviceId(7), DeviceKind::Controller);
        set.set_product(DeviceId(7), product);
        set.set_menu(tap);
        set.menu_mut().unwrap().set_active(true);
        (set, receiver)
    }

    /// The controller's key `control` pressed and released in a batch at
    /// `at`.
    fn press(set: &mut input::SourceSet, control: u32, at: i64) {
        set.begin_batch(TimeUs(at));
        for value in [1, 0] {
            set.packet(&input::Packet {
                device: input::DeviceId(7),
                control: eval::ControlId(control),
                value,
                background: false,
            });
        }
        set.end_batch(TimeUs(at));
    }

    /// The controller's events observed by the fade phase's takeover are
    /// the phase's too, one published after the entry included; those
    /// observed after it are the result's.
    #[test]
    fn a_result_after_a_fade_drops_the_controllers_events_by_its_takeover() {
        let (mut set, receiver) = controller();
        let mut input = ResultInput::new(Arc::new(MenuQueue::default()), Some(receiver));
        press(&mut set, 1, 490);
        assert!(input.enter_from(TimeUs(500)));
        // Observed by the takeover, sent after the entry.
        press(&mut set, 1, 500);
        press(&mut set, 2, 505);
        assert_eq!(input.take(), Some(MenuCommand::Back));
        assert_eq!(input.take(), None);
        // Through the same queue on a result shown at once (design.md
        // "Controller Play Loop", the result): the key 6 steps the gauge,
        // the key 5 retries and the key 3 goes back, in order.
        input.release();
        assert!(input.enter());
        for (control, at) in [(6, 600), (5, 610), (3, 620)] {
            press(&mut set, control, at);
        }
        assert_eq!(input.take(), Some(MenuCommand::NextGauge));
        assert_eq!(input.take(), Some(MenuCommand::Retry));
        assert_eq!(input.take(), Some(MenuCommand::Back));
        assert_eq!(input.take(), None);
    }

    /// More controller events and window keys than the queues hold, sent
    /// while no screen reads them (the loading state, READY, the play),
    /// observed from `from` on.
    fn overfill(set: &mut input::SourceSet, menu: &MenuQueue, from: i64) {
        for n in 0..input::MENU_QUEUE + 8 {
            let at = from + i64::try_from(n).unwrap();
            press(set, 1, at);
            menu.push_stamped(
                MenuInput::Key(MenuKey::Up),
                Some(Observed {
                    stamp: input::Ingress::INITIAL,
                    at: TimeUs(at),
                }),
            );
        }
    }

    /// design.md "Input", Menu input: queues filled while no screen read
    /// them do not stay full into a full play's result after its fade
    /// phase, so a fresh retry and preset step after the takeover are
    /// served, and the result reports none of the drops as its own.
    #[test]
    fn a_result_after_a_fade_takes_fresh_input_after_unread_queues_filled() {
        let (mut set, receiver) = controller();
        let menu = Arc::new(MenuQueue::default());
        let mut input = ResultInput::new(Arc::clone(&menu), Some(receiver));
        input.take_over(super::Owner::Select);
        // The loading state, before the opening lets the queues go.
        overfill(&mut set, &menu, 100);
        input.release();
        // READY and the play.
        overfill(&mut set, &menu, 1_000);
        // The fade phase begins, its fade running out and its result
        // taking over at 3 000; a press during the phase is its own.
        input.fade_began();
        press(&mut set, 1, 2_500);
        input.fade_saving();
        input.fade_saved(TimeUs(3_000), TimeUs(2_600));
        assert!(input.enter_from(TimeUs(3_000)));
        press(&mut set, 5, 3_100);
        let fresh = Some(Observed {
            stamp: input::Ingress::INITIAL,
            at: TimeUs(3_200),
        });
        assert!(
            menu.push_stamped(MenuInput::Key(MenuKey::Down), fresh)
                .queued()
                .is_some()
        );
        assert_eq!(input.pad.unreported(), 0, "no drop is the result's");
        assert_eq!(menu.take_dropped(), 0, "no key drop is the result's");
        assert_eq!(input.take(), Some(MenuCommand::Retry));
        assert_eq!(input.take(), Some(MenuCommand::NextPreset));
        assert_eq!(input.take(), None);
    }

    /// design.md "Input", Menu input: queues filled during a full play's
    /// fade phase, by its deadline and while a save outlasting it runs,
    /// still leave room for the result's fresh input after the takeover,
    /// keep all of it, and report none of the phase's drops as the
    /// result's.
    #[test]
    fn a_result_takes_fresh_input_after_its_fade_phase_filled_the_queues() {
        let (mut set, receiver) = controller();
        let menu = Arc::new(MenuQueue::default());
        let mut input = ResultInput::new(Arc::clone(&menu), Some(receiver));
        input.release();
        input.fade_began();
        // A scratch burst and keys during the fade, its deadline at 2 000:
        // the phase's.
        overfill(&mut set, &menu, 1_000);
        // The save outlasts the fade, until 3 000: the phase's too.
        overfill(&mut set, &menu, 2_100);
        input.fade_saving();
        input.fade_saved(TimeUs(3_000), TimeUs(3_000));
        overfill(&mut set, &menu, 2_500);
        // The result's own, after the takeover, before its entry.
        press(&mut set, 5, 3_100);
        press(&mut set, 2, 3_150);
        for (key, at) in [(MenuKey::Down, 3_200), (MenuKey::Up, 3_250)] {
            let fresh = Some(Observed {
                stamp: input::Ingress::INITIAL,
                at: TimeUs(at),
            });
            assert!(
                menu.push_stamped(MenuInput::Key(key), fresh)
                    .queued()
                    .is_some()
            );
        }
        assert!(input.enter_from(TimeUs(3_000)));
        assert_eq!(input.pad.unreported(), 0, "no drop is the result's");
        assert_eq!(menu.take_dropped(), 0, "no key drop is the result's");
        assert_eq!(input.take(), Some(MenuCommand::Retry));
        assert_eq!(input.take(), Some(MenuCommand::Back));
        assert_eq!(input.take(), Some(MenuCommand::NextPreset));
        assert_eq!(input.take(), Some(MenuCommand::PrevPreset));
        assert_eq!(input.take(), None);
    }

    /// The save's end is read with nothing refused, and the takeover is
    /// published only once the queues hold none of the phase's input
    /// ([`super::ResultInput::fade_saved`]): what the save's overrun sent is
    /// refused uncounted, so a fresh retry and key observed after the
    /// reading, sent before the queues are trimmed, find room and are
    /// served, and a press of the phase's sent then is dropped.
    #[test]
    fn a_press_as_the_saves_end_is_read_finds_room_and_is_served() {
        let (mut set, receiver) = controller();
        let menu = Arc::new(MenuQueue::default());
        let mut input = ResultInput::new(Arc::clone(&menu), Some(receiver));
        input.release();
        input.fade_began();
        // The fade runs out at 2 000 and the save overruns it: nothing is
        // queued or counted.
        overfill(&mut set, &menu, 1_000);
        overfill(&mut set, &menu, 2_100);
        assert_eq!(menu.queued_keys(), 0);
        assert_eq!(menu.dropped(), 0);
        assert_eq!(input.pad.unreported(), 0);
        // The save's end is read at 3 000 under the senders' lock; until the
        // queues are trimmed, a late press of the phase's and the result's
        // first ones arrive.
        input.fade_saving();
        press(&mut set, 1, 2_900);
        press(&mut set, 5, 3_100);
        let fresh = Some(Observed {
            stamp: input::Ingress::INITIAL,
            at: TimeUs(3_200),
        });
        assert!(
            menu.push_stamped(MenuInput::Key(MenuKey::Down), fresh)
                .queued()
                .is_some()
        );
        input.fade_saved(TimeUs(3_000), TimeUs(3_000));
        // Published; the result takes the queues over at the fade's end.
        assert!(input.enter_from(TimeUs(3_000)));
        assert_eq!(input.pad.unreported(), 0, "no drop is the result's");
        assert_eq!(menu.take_dropped(), 0, "no key drop is the result's");
        assert_eq!(input.take(), Some(MenuCommand::Retry));
        assert_eq!(input.take(), Some(MenuCommand::NextPreset));
        assert_eq!(input.take(), None);
    }

    /// design.md "Input", Menu input: while the launch screen shows, the
    /// queues refuse everything uncounted, so a scratch burst and keys then
    /// take no room; selection's takeover reads the clock with the
    /// controller's refusal lifted, so a late press of the launch screen's
    /// sent as it reads is dropped, and the fresh press and key observed
    /// after it are served, with none of the launch screen's input or drops
    /// selection's.
    #[test]
    fn selection_takes_fresh_input_after_the_launch_screen_filled_the_queues() {
        let (mut set, receiver) = controller();
        let menu = Arc::new(MenuQueue::default());
        let mut input = ResultInput::new(Arc::clone(&menu), Some(receiver));
        input.withhold();
        overfill(&mut set, &menu, 1_000);
        assert_eq!(menu.queued_keys(), 0);
        assert_eq!(menu.dropped(), 0);
        assert_eq!(input.pad.unreported(), 0);
        let at = input.take_over_at(super::Owner::Select, || {
            // Sent while the clock is read: the launch screen's.
            press(&mut set, 1, 2_900);
            TimeUs(3_000)
        });
        assert_eq!(at, TimeUs(3_000));
        assert_eq!(input.owner(), super::Owner::Select);
        // A press observed by the takeover and sent after it: refused.
        press(&mut set, 1, 2_950);
        press(&mut set, 5, 3_100);
        let observed = |at| {
            Some(Observed {
                stamp: input::Ingress::INITIAL,
                at: TimeUs(at),
            })
        };
        assert_eq!(
            menu.push_stamped(MenuInput::Key(MenuKey::Up), observed(2_990)),
            crate::select::Pushed::Refused
        );
        assert!(
            menu.push_stamped(MenuInput::Key(MenuKey::Down), observed(3_200))
                .queued()
                .is_some()
        );
        assert_eq!(input.pad.unreported(), 0, "no drop is selection's");
        assert_eq!(menu.take_dropped(), 0, "no key drop is selection's");
        assert_eq!(
            input.pad.pop_stamped().map(|(e, ..)| e),
            Some(input::MenuEvent::Key(5))
        );
        assert_eq!(input.pad.pop(), None);
        assert_eq!(menu.pop(), Some(MenuInput::Key(MenuKey::Down)));
        assert_eq!(menu.pop(), None);
    }

    /// A skip the fade phase takes moves the takeover to its receipt (the
    /// save over before it): what is observed after the receipt is the
    /// result's from then on, and what was observed by it still the
    /// phase's.
    #[test]
    fn a_skip_in_the_fade_phase_keeps_what_comes_after_its_receipt() {
        let (mut set, receiver) = controller();
        let menu = Arc::new(MenuQueue::default());
        let mut input = ResultInput::new(Arc::clone(&menu), Some(receiver));
        input.release();
        input.fade_began();
        input.fade_saving();
        input.fade_saved(TimeUs(5_000), TimeUs(3_000));
        press(&mut set, 1, 3_500);
        input.fade_skipped(TimeUs(4_000));
        press(&mut set, 2, 3_900);
        press(&mut set, 5, 4_100);
        assert!(input.enter_from(TimeUs(4_000)));
        assert_eq!(input.take(), Some(MenuCommand::Retry));
        assert_eq!(input.take(), None);
    }

    /// The same without a fade phase: the result's preparation takes the
    /// queues over and reports none of the drops made before as its own.
    #[test]
    fn a_result_preparation_reports_no_drop_made_while_no_screen_read() {
        let (mut set, receiver) = controller();
        let menu = Arc::new(MenuQueue::default());
        let mut input = ResultInput::new(Arc::clone(&menu), Some(receiver));
        input.release();
        overfill(&mut set, &menu, 1_000);
        assert!(input.enter());
        press(&mut set, 1, 3_000);
        assert_eq!(input.pad.unreported(), 0, "no drop is the result's");
        assert_eq!(menu.take_dropped(), 0, "no key drop is the result's");
        assert_eq!(input.take(), Some(MenuCommand::Back));
    }

    /// A quit back to selection from the loading state or READY: what the
    /// queues dropped while no screen read them is not selection's to
    /// report, and selection takes its own input from there.
    #[test]
    fn selection_after_a_quit_reports_no_drop_made_while_no_screen_read() {
        let (mut set, receiver) = controller();
        let menu = Arc::new(MenuQueue::default());
        let mut input = ResultInput::new(Arc::clone(&menu), Some(receiver));
        input.take_over(super::Owner::Select);
        overfill(&mut set, &menu, 100);
        input.release();
        overfill(&mut set, &menu, 1_000);
        input.take_over(super::Owner::Select);
        assert_eq!(input.pad.unreported(), 0, "no drop is selection's");
        assert_eq!(menu.take_dropped(), 0, "no key drop is selection's");
        press(&mut set, 1, 2_000);
        assert!(input.pad.pop().is_some());
        assert!(input.pad.pop().is_none());
    }
}
