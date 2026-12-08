use bms_model::TimeUs;
use input::GateState;

use crate::attempt::{Preparation, PreparationRefusal};
use crate::live::{
    FirstOpening, InputWaitError, Leave, LiveError, LoadingGate, OpenPolicy, Opening, PREP_SLICE,
    Played, Rig, open_and_play, preflight, refused, threads_over, wait_cutoff,
};
use crate::prep::{PrepHandle, PrepKey, PrepPoll, Readiness};
use crate::session::{Command, Loaded, PlayStart, Settings};
use crate::tuning::Tuning;

pub const QUIET: TimeUs = TimeUs(1_000_000);

#[must_use]
pub const fn loading_minimum(loadend: Option<TimeUs>) -> TimeUs {
    match loadend {
        Some(d) if d.0 > 0 => d,
        _ => TimeUs(0),
    }
}

#[must_use]
pub const fn minimum_ends(ack: TimeUs, loadend: Option<TimeUs>) -> TimeUs {
    TimeUs(ack.0.saturating_add(loading_minimum(loadend).0))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AcceptanceRevision {
    pub window: u64,
    pub input: u64,
    pub reducer: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TuningSnapshot {
    pub stable: bool,
    pub values: Option<Tuning>,
    pub revision: AcceptanceRevision,
    pub held: bool,
    pub overflow: bool,
    pub focused: bool,
    pub focus_losses: u64,
    pub last_activity: Option<TimeUs>,
}

impl TuningSnapshot {
    pub const IDLE: Self = Self {
        stable: true,
        values: None,
        revision: AcceptanceRevision {
            window: 0,
            input: 0,
            reducer: 0,
        },
        held: false,
        overflow: false,
        focused: true,
        focus_losses: 0,
        last_activity: None,
    };

    #[must_use]
    pub const fn quiet_at(&self, now: TimeUs) -> bool {
        let quiet = match self.last_activity {
            Some(last) => now.0 >= last.0.saturating_add(QUIET.0),
            None => true,
        };
        quiet && self.stable && self.focused && !self.held && !self.overflow
    }

    #[must_use]
    pub const fn quiet_deadline(&self, now: TimeUs) -> Option<TimeUs> {
        let Some(last) = self.last_activity else {
            return None;
        };
        let at = last.0.saturating_add(QUIET.0);
        if at > now.0 && self.stable && self.focused && !self.held && !self.overflow {
            Some(TimeUs(at))
        } else {
            None
        }
    }

    #[must_use]
    pub fn unchanged_since(&self, earlier: &Self, now: TimeUs) -> bool {
        earlier.stable && self.revision == earlier.revision && self.quiet_at(now)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revalidated {
    Closed,
    Changed,
}

pub trait LoadingRig: Rig {
    fn loading_lifetime(&self) -> u64 {
        0
    }
    fn loading_ack(&self) -> Option<(u64, TimeUs)> {
        Some((self.loading_lifetime(), TimeUs(i64::MIN)))
    }
    fn loadend(&self) -> Option<TimeUs> {
        None
    }
    fn loading_wait(&mut self, until: Option<TimeUs>) {
        let _ = until;
        self.wait();
    }
    fn loading_poll(
        &mut self,
        handle: &mut PrepHandle,
        until: Option<TimeUs>,
    ) -> Result<PrepPoll<Preparation>, Self::ScreenError> {
        poll_until(self, handle, until)
    }
    fn loading_refusal(&self, lifetime: u64) -> Result<(), Self::ScreenError> {
        let _ = lifetime;
        Ok(())
    }
    fn tuning_snapshot(&mut self) -> Result<TuningSnapshot, InputWaitError> {
        Ok(TuningSnapshot::IDLE)
    }
    fn apply_snapshot(&mut self, snapshot: &TuningSnapshot, settings: &mut Settings) {
        let _ = snapshot;
        self.before_play(settings);
    }
    fn refresh_presentation(
        &mut self,
        loaded: &Loaded,
    ) -> Result<Option<PreparationRefusal>, InputWaitError> {
        self.begin_presentation(loaded)
    }
    fn revalidate_and_close(
        &mut self,
        at_o1: &TuningSnapshot,
        generation: u32,
    ) -> Result<Revalidated, InputWaitError> {
        let _ = (at_o1, generation);
        Ok(Revalidated::Closed)
    }
    fn close_acceptance(&mut self, generation: u32) -> Result<TuningSnapshot, InputWaitError> {
        let _ = generation;
        self.tuning_snapshot()
    }
    fn reopen_acceptance(&mut self) -> Result<(), InputWaitError> {
        Ok(())
    }
    fn focus_deferred(&self) -> bool {
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PrepState {
    Pending,
    Ready,
    Refused(PreparationRefusal),
    Cancelled,
}

impl PrepState {
    fn of(answer: Preparation) -> Self {
        match answer {
            Preparation::Ready => Self::Ready,
            Preparation::Cancelled => Self::Cancelled,
            Preparation::Refused(why) => Self::Refused(why),
            Preparation::Missed => Self::Cancelled,
        }
    }
}

#[derive(Debug)]
pub struct LoadingOpener {
    lifetime: u64,
    ack: Option<TimeUs>,
    handle: PrepHandle,
    latch: PrepState,
    begin_again: bool,
    closed: bool,
}

impl LoadingOpener {
    fn minimum_passed<R: LoadingRig>(&self, rig: &R, now: TimeUs) -> bool {
        self.ack
            .is_some_and(|at| now.0 >= minimum_ends(at, rig.loadend()).0)
    }
}

pub fn load_and_open<R: LoadingRig>(
    loaded: &mut Loaded,
    rig: &mut R,
) -> Result<Leave, LiveError<R::ScreenError>> {
    loaded.prepare_score();
    if rig.screen_failed() {
        rig.prepare_screen().map_err(LiveError::Screen)?;
    }
    let key = loaded.prep_key();
    let handle = rig.begin_preparation(loaded, key);
    let mut opener = LoadingOpener {
        lifetime: rig.loading_lifetime(),
        ack: None,
        handle,
        latch: PrepState::Pending,
        begin_again: false,
        closed: false,
    };
    let left = crate::live::run_chart_with(loaded, rig, FirstOpening::Loading(&mut opener));
    loaded.end_ahead();
    let ended = match &left {
        Ok(Leave::Back) => false,
        Ok(Leave::Quit) => true,
        Err(e) => !matches!(
            e,
            LiveError::Preparation(_) | LiveError::Restore(_) | LiveError::Logic(_)
        ),
    };
    if opener.closed && !ended {
        rig.reopen_acceptance().map_err(LiveError::Input)?;
        threads_over(rig)?;
    }
    left
}

pub(crate) fn play_loading<R: LoadingRig>(
    loaded: &mut Loaded,
    rig: &mut R,
    opener: &mut LoadingOpener,
) -> Result<Option<Played>, LiveError<R::ScreenError>> {
    match ready_loading(loaded, rig, opener)? {
        Some(start) => open_and_play(loaded, rig, start, OpenPolicy::Loading(opener)),
        None => Ok(None),
    }
}

enum Before {
    Ready,
    Retry,
    Left,
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn ready_loading<R: LoadingRig>(
    loaded: &mut Loaded,
    rig: &mut R,
    opener: &mut LoadingOpener,
) -> Result<Option<PlayStart>, LiveError<R::ScreenError>> {
    loop {
        let mut start = None;
        let before = before_commit(loaded, rig, opener, &mut start);
        let start = match (before, start) {
            (Ok(Before::Ready), Some(start)) => start,
            (Ok(Before::Retry), start) => {
                if let Some(start) = start {
                    rig.end_presentation();
                    loaded.withdraw(start);
                }
                continue;
            }
            (Ok(Before::Ready | Before::Left), start) => {
                dispose(loaded, rig, start);
                threads_over(rig)?;
                return Ok(None);
            }
            (Err(e), start) => {
                dispose(loaded, rig, start);
                return Err(refused(rig, e));
            }
        };
        let after = commit(loaded, rig, opener);
        return match after {
            Ok(true) => Ok(Some(start)),
            Ok(false) => {
                rig.end_presentation();
                loaded.withdraw(start);
                threads_over(rig)?;
                Ok(None)
            }
            Err(e) => {
                rig.end_presentation();
                loaded.withdraw(start);
                Err(e)
            }
        };
    }
}

fn dispose<R: Rig>(loaded: &mut Loaded, rig: &mut R, start: Option<PlayStart>) {
    rig.discard_attempt();
    if let Some(start) = start {
        rig.end_presentation();
        loaded.withdraw(start);
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn commit<R: LoadingRig>(
    loaded: &mut Loaded,
    rig: &mut R,
    opener: &mut LoadingOpener,
) -> Result<bool, LiveError<R::ScreenError>> {
    rig.commit_attempt().map_err(LiveError::Screen)?;
    if !opener.minimum_passed(rig, rig.now()) {
        let generation = next_generation(rig.candidate());
        rig.reopen_acceptance().map_err(LiveError::Input)?;
        opener.closed = false;
        let snapshot = loop {
            if !wait_loading(rig, opener, true)? {
                return Ok(false);
            }
            let snapshot = rig.close_acceptance(generation).map_err(LiveError::Input)?;
            opener.closed = true;
            let now = rig.now();
            if opener.minimum_passed(rig, now) && snapshot.quiet_at(now) {
                break snapshot;
            }
            rig.reopen_acceptance().map_err(LiveError::Input)?;
            opener.closed = false;
        };
        rig.apply_snapshot(&snapshot, loaded.settings_mut());
    }
    rig.end_loading().map_err(LiveError::Screen)?;
    if !wait_cutoff(rig, quit_look)? {
        return Ok(false);
    }
    preflight(rig)?;
    Ok(!quit_look(rig))
}

fn quit_look<R: Rig>(rig: &mut R) -> bool {
    let mut quit = rig.quitting();
    while let Some(c) = rig.take() {
        quit |= c == Command::Quit;
    }
    quit
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn before_commit<R: LoadingRig>(
    loaded: &mut Loaded,
    rig: &mut R,
    opener: &mut LoadingOpener,
    start: &mut Option<PlayStart>,
) -> Result<Before, LiveError<R::ScreenError>> {
    let at_o1 = loop {
        if !wait_loading(rig, opener, false)? {
            return Ok(Before::Left);
        }
        let at_o1 = rig.tuning_snapshot().map_err(LiveError::Input)?;
        if at_o1.quiet_at(rig.now()) {
            break at_o1;
        }
    };
    rig.apply_snapshot(&at_o1, loaded.settings_mut());
    rig.prepare_screen().map_err(LiveError::Screen)?;
    let begun = loaded.begin_play();
    let number = begun.attempt;
    *start = Some(begun);
    if let Err(unfit) = loaded.refit_practice() {
        return Err(LiveError::Preparation(PreparationRefusal {
            location: None,
            reason: unfit.to_string(),
        }));
    }
    if let Some(refusal) = rig.refresh_presentation(loaded).map_err(LiveError::Input)? {
        return Err(LiveError::Preparation(refusal));
    }
    if !crate::live::audio_ready(rig)? {
        let _ = quit_look(rig);
        return Ok(Before::Left);
    }
    loop {
        let now = loaded.prep_key();
        if opener.begin_again || moved(&now, opener.handle.key()) {
            opener.handle = rig.begin_preparation(loaded, now);
            opener.latch = PrepState::Pending;
            opener.begin_again = false;
        }
        while opener.latch == PrepState::Pending {
            let deadline = std::time::Instant::now() + PREP_SLICE;
            match rig
                .poll_preparation(&mut opener.handle, deadline)
                .map_err(LiveError::Screen)?
            {
                PrepPoll::Pending => {}
                PrepPoll::Done(answer) => opener.latch = PrepState::of(answer),
            }
        }
        match &opener.latch {
            PrepState::Refused(why) => return Err(LiveError::Preparation(why.clone())),
            PrepState::Cancelled => {
                threads_over(rig)?;
                let _ = quit_look(rig);
                return Ok(Before::Left);
            }
            PrepState::Ready | PrepState::Pending => {}
        }
        match rig
            .ready_attempt(number, &opener.handle)
            .map_err(LiveError::Screen)?
        {
            Readiness::Ready => break,
            Readiness::Stale(stale) => {
                preflight(rig)?;
                if quit_look(rig) {
                    return Ok(Before::Left);
                }
                let now = loaded.prep_key().with_screen(stale.screen);
                if now == *opener.handle.key() {
                    return Err(LiveError::Screen(stale.lost));
                }
                opener.begin_again = true;
                let tuning = rig.tuning_snapshot().map_err(LiveError::Input)?;
                if !tuning.unchanged_since(&at_o1, rig.now()) {
                    return Ok(Before::Retry);
                }
            }
        }
    }
    if let Some(at) = loaded.restore_at() {
        rig.restore_ready(at).map_err(LiveError::Restore)?;
    }
    preflight(rig)?;
    if quit_look(rig) {
        return Ok(Before::Left);
    }
    match rig
        .revalidate_and_close(&at_o1, next_generation(rig.candidate()))
        .map_err(LiveError::Input)?
    {
        Revalidated::Closed => {
            opener.closed = true;
            Ok(Before::Ready)
        }
        Revalidated::Changed => Ok(Before::Retry),
    }
}

fn next_generation(gate: GateState) -> u32 {
    gate.generation.wrapping_add(1).max(1)
}

pub(crate) fn moved(now: &PrepKey, was: &PrepKey) -> bool {
    let changes = now.changes(was);
    !crate::prep::Changes {
        screen: false,
        ..changes
    }
    .none()
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn wait_loading<R: LoadingRig>(
    rig: &mut R,
    opener: &mut LoadingOpener,
    committed: bool,
) -> Result<bool, LiveError<R::ScreenError>> {
    let mut wake = None;
    let mut looked = false;
    loop {
        let first = !std::mem::replace(&mut looked, true);
        if opener.latch == PrepState::Pending {
            let until = if first { Some(rig.now()) } else { wake };
            if let PrepPoll::Done(answer) = rig
                .loading_poll(&mut opener.handle, until)
                .map_err(LiveError::Screen)?
            {
                opener.latch = PrepState::of(answer);
            }
        } else if !first {
            rig.loading_wait(wake);
        }
        threads_over(rig)?;
        if let PrepState::Refused(why) = &opener.latch {
            return Err(LiveError::Preparation(why.clone()));
        }
        if rig.quitting() {
            return Ok(false);
        }
        rig.loading_refusal(opener.lifetime)
            .map_err(LiveError::Screen)?;
        let lost = rig.screen_failed();
        if committed && lost {
            return Err(LiveError::ScreenLost);
        }
        if quit_look(rig) || opener.latch == PrepState::Cancelled {
            return Ok(false);
        }
        if lost {
            if committed {
                return Err(LiveError::ScreenLost);
            }
            rig.prepare_screen().map_err(LiveError::Screen)?;
        }
        if opener.ack.is_none()
            && let Some((lifetime, at)) = rig.loading_ack()
            && lifetime == opener.lifetime
        {
            opener.ack = Some(at);
        }
        let now = rig.now();
        let tuning = rig.tuning_snapshot().map_err(LiveError::Input)?;
        if opener.minimum_passed(rig, now) && tuning.quiet_at(now) {
            return Ok(true);
        }
        wake = next_wake(opener, rig, now, &tuning);
    }
}

pub fn poll_until<R: LoadingRig + ?Sized>(
    rig: &mut R,
    handle: &mut PrepHandle,
    until: Option<TimeUs>,
) -> Result<PrepPoll<Preparation>, R::ScreenError> {
    let slice = wait_slice(until, rig.now(), PREP_SLICE);
    rig.poll_preparation(handle, std::time::Instant::now() + slice)
}

#[must_use]
#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
pub fn wait_slice(
    until: Option<TimeUs>,
    now: TimeUs,
    most: std::time::Duration,
) -> std::time::Duration {
    until.map_or(most, |u| {
        most.min(std::time::Duration::from_micros(
            u.0.saturating_sub(now.0).max(0).unsigned_abs(),
        ))
    })
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn next_wake<R: LoadingRig>(
    opener: &LoadingOpener,
    rig: &R,
    now: TimeUs,
    tuning: &TuningSnapshot,
) -> Option<TimeUs> {
    let minimum = opener
        .ack
        .map(|ack| minimum_ends(ack, rig.loadend()))
        .filter(|end| end.0 > now.0);
    match (minimum, tuning.quiet_deadline(now)) {
        (Some(a), Some(b)) => Some(TimeUs(a.0.min(b.0))),
        (a, b) => a.or(b),
    }
}

impl<R: LoadingRig> LoadingGate<R> for LoadingOpener {
    fn open(
        &mut self,
        loaded: &mut Loaded,
        rig: &mut R,
        lead_in: TimeUs,
        generation: u32,
    ) -> Result<Option<Opening<R::Reader>>, LiveError<R::ScreenError>> {
        open_loading(self, loaded, rig, lead_in, generation)
    }
}

#[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
fn open_loading<R: LoadingRig>(
    opener: &mut LoadingOpener,
    loaded: &mut Loaded,
    rig: &mut R,
    lead_in: TimeUs,
    generation: u32,
) -> Result<Option<Opening<R::Reader>>, LiveError<R::ScreenError>> {
    loop {
        let opened = if rig.gated() {
            rig.open_candidate(lead_in, generation)
        } else {
            rig.open(lead_in).map(Some)
        };
        if let Some(opening) = opened.map_err(LiveError::Input)? {
            opener.closed = false;
            return Ok(Some(opening));
        }
        let mut for_focus = rig.focus_deferred();
        rig.defer();
        rig.reopen_acceptance().map_err(LiveError::Input)?;
        opener.closed = false;
        let mut wake = None;
        let mut waited = false;
        let snapshot = loop {
            if std::mem::replace(&mut waited, true) {
                rig.loading_wait(wake);
            } else {
                rig.wait();
            }
            preflight(rig)?;
            if quit_look(rig) {
                return Ok(None);
            }
            for_focus |= rig.focus_deferred();
            if rig.holding() {
                wake = None;
                continue;
            }
            if for_focus {
                let tuning = rig.tuning_snapshot().map_err(LiveError::Input)?;
                let now = rig.now();
                if !tuning.quiet_at(now) {
                    wake = tuning.quiet_deadline(now);
                    continue;
                }
            }
            let snapshot = rig.close_acceptance(generation).map_err(LiveError::Input)?;
            opener.closed = true;
            let now = rig.now();
            if !for_focus || snapshot.quiet_at(now) {
                break snapshot;
            }
            wake = snapshot.quiet_deadline(now);
            rig.reopen_acceptance().map_err(LiveError::Input)?;
            opener.closed = false;
        };
        rig.apply_snapshot(&snapshot, loaded.settings_mut());
        rig.end_loading().map_err(LiveError::Screen)?;
        preflight(rig)?;
        if quit_look(rig) {
            return Ok(None);
        }
    }
}
