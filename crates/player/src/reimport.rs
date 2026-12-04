//! The skins installed for every chart follow the live `[bga]` (design.md
//! "beatoraja Lua Skins", installation and specialization; "Differences
//! from the source", BGA setting): a choice on the select screen whose
//! BGA setting differs from the one a kind's installation was imported
//! with re-imports that kind.
//!
//! - Play: an installed play skin becomes a pending one at that choice
//!   (`RenderLink::pend`), re-imported whole as its specialization for the
//!   setting and kept for its own ([`crate::imports::PendingPlay::installed`]),
//!   so the decision screen's early staging, the pending presentation and
//!   the loading hold carry it as they carry a Lua skin's specialization.
//! - Decision and a fixed result: one job on a `skin-import` thread from
//!   the choice imports them, one after the other ([`Reimport::at_choice`]).
//!   The attempt's preparation waits for it before the result's image
//!   stage ([`Reimport::wait`]), so no import runs into play. The result
//!   takes its re-import at once ([`Reimport::take_result`]), installed by
//!   the attempt's result upload; the decision skin is installed at the
//!   next return to selection ([`Reimport::install_decision`]), so the
//!   decision screen of the choice that began it draws the skin installed
//!   before.
//! - A refused re-import keeps the installation, with a notice and a log
//!   line; nothing falls back to a built-in presentation.

use std::sync::Arc;
use std::time::{Duration, Instant};

use game::{Preparation, SkinChoice};
use skin_beatoraja::Cancel;
use skin_model::ScreenKind;

use crate::imports::{self, Build, ImportTarget, Job, KindOutcome, PendingPlay, Ran, SkinSession};
use crate::render_side::{PendingSelect, RenderLink};
use crate::ui_text::{Label, Message};

/// The kinds startup installed for every chart, what they were imported
/// with, and how a kind is built again.
#[derive(Default)]
pub struct Installed {
    /// The installed play skin, re-imported as its specialization for
    /// another setting; none when play's skin is pending or not configured.
    pub play: Option<Arc<PendingPlay>>,
    /// The installed decision skin's choice.
    pub decision: Option<SkinChoice>,
    /// The fixed result skin's choice: one with no fact pending, installed
    /// for every chart.
    pub result: Option<SkinChoice>,
    /// The session startup imported every kind with.
    pub session: SkinSession,
    /// The target startup packed for.
    pub target: Option<ImportTarget>,
    /// How a kind is built ([`imports::build`] in production).
    pub build: Option<Build>,
}

impl std::fmt::Debug for Installed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Installed")
            .field("play", &self.play.is_some())
            .field("decision", &self.decision.is_some())
            .field("result", &self.result.is_some())
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl Installed {
    /// Nothing installed yet in `session`, built by `build`.
    pub fn new(session: SkinSession, build: Build) -> Self {
        Self {
            session,
            build: Some(build),
            ..Self::default()
        }
    }
}

/// The kinds one re-import job built for `session`, each `None` when it
/// was not asked for.
#[derive(Debug)]
pub struct Rebuilt {
    pub session: SkinSession,
    pub decision: Option<KindOutcome>,
    pub result: Option<KindOutcome>,
}

/// A re-import job in flight: its session, the kinds it builds and the
/// job; `obsolete` once the choice that began it was left before its play
/// ([`Reimport::cancel`]), its outcome dropped.
struct Running {
    session: SkinSession,
    decision: bool,
    result: bool,
    obsolete: bool,
    job: Job<Rebuilt>,
}

/// What a choice does with the play skin.
#[derive(Debug)]
pub enum PlayAtChoice {
    /// Nothing: its installation fits the setting, or it is already
    /// built for each attempt.
    Kept,
    /// The installed play skin, from now on built for each attempt: the
    /// rig keeps it as its pending play skin.
    Pending(Arc<PendingPlay>),
}

/// The re-imports of the installed kinds as the game thread keeps them
/// through the run. A job still running when the run ends is settled by
/// the rig's shut-down ([`Reimport::settle`]).
#[derive(Default)]
pub struct Reimport {
    installed: Installed,
    /// The session the installed decision skin was imported with.
    decision: SkinSession,
    /// The job in flight.
    job: Option<Running>,
    /// An ended job's kinds, not yet taken.
    landed: Option<Rebuilt>,
    /// Play's pending marker asked of the render thread at a choice, held
    /// until answered: dropped unanswered, it would be withdrawn.
    pend: Option<PendingSelect>,
    /// The re-imported decision skin's installation in flight, for its
    /// session.
    select: Option<(SkinSession, PendingSelect)>,
}

impl std::fmt::Debug for Reimport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reimport")
            .field("installed", &self.installed)
            .field("decision", &self.decision)
            .field("running", &self.job.is_some())
            .finish_non_exhaustive()
    }
}

impl Reimport {
    /// The kinds startup `installed`.
    pub fn new(installed: Installed) -> Self {
        Self {
            decision: installed.session,
            installed,
            ..Self::default()
        }
    }

    /// The kinds a choice in `live` re-imports, the fixed result's when
    /// `result` (its session) differs.
    fn wanted(&self, live: SkinSession, result: Option<SkinSession>) -> (bool, bool) {
        // A decision re-import for `live` landed or installing is not asked
        // for again.
        let on_its_way = self.select.as_ref().is_some_and(|(s, _)| *s == live)
            || self
                .landed
                .as_ref()
                .is_some_and(|r| r.session == live && r.decision.is_some());
        let decision = self.installed.decision.is_some() && self.decision != live && !on_its_way;
        let result = self.installed.result.is_some() && result.is_some_and(|s| s != live);
        (decision, result)
    }

    /// A chart chosen on the select screen in `live`, the fixed result
    /// skin's session `result` (none when the result skin is not fixed):
    /// the installed play skin marked pending on `render` when its setting
    /// differs, and the job begun for the decision and result skins whose
    /// setting differs, unless one runs for `live`. A job of an earlier
    /// choice left before its play, or begun for another setting, is
    /// settled first ([`settle`](Self::settle), `end_run` its run's end).
    pub fn at_choice(
        &mut self,
        render: &RenderLink,
        live: SkinSession,
        result: Option<SkinSession>,
        end_run: impl FnMut() -> bool,
    ) -> PlayAtChoice {
        if self
            .job
            .as_ref()
            .is_some_and(|r| r.obsolete || r.session != live)
        {
            self.settle(end_run);
        }
        let play = match self.installed.play.take() {
            Some(p) if p.base_session() != live => {
                log::info!("skin: play: re-imported for each attempt from now on: [bga] changed");
                self.pend = Some(render.pend(ScreenKind::Play));
                PlayAtChoice::Pending(p)
            }
            kept => {
                self.installed.play = kept;
                PlayAtChoice::Kept
            }
        };
        let (decision, result) = self.wanted(live, result);
        if self.job.is_some() || !(decision || result) {
            return play;
        }
        let (Some(build), Some(target)) = (self.installed.build.clone(), self.installed.target)
        else {
            return play;
        };
        let decision = decision.then(|| self.installed.decision.clone()).flatten();
        let result = result.then(|| self.installed.result.clone()).flatten();
        let asked = (decision.is_some(), result.is_some());
        log::info!(
            "skin: re-importing for [bga] {:?} expand {:?}:{}{}",
            live.bga,
            live.expand,
            if decision.is_some() { " decision" } else { "" },
            if result.is_some() { " result" } else { "" },
        );
        let job = move |cancel: &Cancel| {
            let one = |kind, choice: Option<SkinChoice>| {
                choice.map(|c| {
                    if cancel.is_cancelled() {
                        return KindOutcome::Refused(imports::STOPPED.to_owned());
                    }
                    build(kind, &c, live, &target, cancel)
                })
            };
            let decision = one(ScreenKind::Decision, decision);
            let result = one(ScreenKind::Result, result);
            Rebuilt {
                session: live,
                decision,
                result,
            }
        };
        match imports::spawn_job(job) {
            Ok(job) => {
                self.job = Some(Running {
                    session: live,
                    decision: asked.0,
                    result: asked.1,
                    obsolete: false,
                    job,
                });
            }
            Err(why) => log::warn!("skin: the re-import cannot begin: {why}"),
        }
        play
    }

    /// Whether a job runs: an import beside the play's early
    /// specialization, which its admission charges.
    pub const fn running(&self) -> bool {
        self.job.is_some()
    }

    /// Whether a job still runs once its end is looked at: what the
    /// attempt's preparation waits for before the result's image stage, so
    /// no import runs into play, the fixed result skin's re-import among
    /// it.
    pub fn busy(&mut self) -> bool {
        self.poll();
        self.job.is_some()
    }

    /// The job's end taken, if it ended; it does not block.
    pub fn poll(&mut self) {
        let Some(running) = self.job.as_mut() else {
            return;
        };
        if let Some(ran) = running.job.poll()
            && let Some(running) = self.job.take()
            && !running.obsolete
        {
            self.land(&running, ran);
        }
    }

    /// The choice that began the job was left before its play (its load
    /// cancelled or refused, or Back): the job is cancelled, not waited
    /// for, and what it builds is dropped; the next choice settles it
    /// before it begins its own ([`at_choice`](Self::at_choice)).
    pub fn cancel(&mut self) {
        if let Some(running) = self.job.as_mut() {
            running.job.canceller().cancel();
            running.obsolete = true;
        }
    }

    /// The job's end waited for until `until`: `quit` (the attempt's quit)
    /// cancels it and waits for its thread's end, `end_run` cancels it and
    /// gives it up past [`imports::STOP_WAIT`]. Whether it ended.
    pub fn wait(
        &mut self,
        until: Instant,
        quit: impl FnMut() -> bool,
        end_run: impl FnMut() -> bool,
    ) -> bool {
        let Some(running) = self.job.as_mut() else {
            return true;
        };
        match running.job.wait_until(Some(until), quit, end_run) {
            None => false,
            Some(ran) => {
                // A job a signal cancelled built nothing to keep.
                if let Some(running) = self.job.take()
                    && !running.job.signaled()
                    && !running.obsolete
                {
                    self.land(&running, ran);
                }
                true
            }
        }
    }

    /// Keeps `running`'s outcome `ran`; a job that panicked or ended
    /// silently refuses each kind it was asked for, and one given up
    /// leaves nothing.
    fn land(&mut self, running: &Running, ran: Ran<Rebuilt>) {
        self.landed = match ran {
            Ran::Done(r) => Some(r),
            Ran::Refused(why) => Some(Rebuilt {
                session: running.session,
                decision: running.decision.then(|| KindOutcome::Refused(why.clone())),
                result: running.result.then(|| KindOutcome::Refused(why)),
            }),
            Ran::Abandoned => None,
        };
    }

    /// The fixed result skin's re-import for `live`, taken once; one for
    /// another session is dropped.
    pub fn take_result(&mut self, live: SkinSession) -> Option<KindOutcome> {
        self.poll();
        let landed = self.landed.as_mut()?;
        let result = landed.result.take();
        if landed.session != live {
            return None;
        }
        result
    }

    /// The decision skin's re-import, on the select screen: an
    /// installation in flight looked at, else a landed re-import for
    /// `live` installed on `render` (one for another session dropped).
    /// The notice of a refusal, which keeps the installation.
    pub fn install_decision(&mut self, render: &RenderLink, live: SkinSession) -> Option<String> {
        if let Some((session, pending)) = self.select.as_mut() {
            let session = *session;
            let answer = pending.poll(Duration::ZERO)?;
            self.select = None;
            return match answer {
                Ok(Preparation::Ready) => {
                    self.decision = session;
                    log::info!("skin: decision: re-imported for [bga] {:?}", session.bga);
                    None
                }
                Ok(Preparation::Refused(why)) => Some(kept(ScreenKind::Decision, &why.to_string())),
                Ok(Preparation::Cancelled | Preparation::Missed) => {
                    Some(kept(ScreenKind::Decision, "its installation was withdrawn"))
                }
                Err(e) => Some(kept(ScreenKind::Decision, &game::Chain(&e).to_string())),
            };
        }
        self.poll();
        let landed = self.landed.as_mut()?;
        let decision = landed.decision.take();
        let session = landed.session;
        if landed.decision.is_none() && landed.result.is_none() {
            self.landed = None;
        }
        if session != live {
            return None;
        }
        match decision? {
            KindOutcome::Bundle(bundle, _, script) => {
                let pending = render.select_with(ScreenKind::Decision, Some(bundle), script);
                self.select = Some((session, pending));
                None
            }
            KindOutcome::Refused(why) => Some(kept(ScreenKind::Decision, &why)),
            KindOutcome::Pending(_, note) | KindOutcome::ResultPending(_, note) => {
                Some(kept(ScreenKind::Decision, &note.refusal()))
            }
        }
    }

    /// Play's pending marker asked at a choice, answered: waits for it at
    /// most the render link's bound, `stop` asked between slices; a
    /// refusal or failure is logged (the attempt's specialization then
    /// installs with its commit all the same).
    pub fn settle_pend(&mut self, mut stop: impl FnMut() -> bool) {
        let Some(mut pending) = self.pend.take() else {
            return;
        };
        while !stop() {
            match pending.poll(crate::render_side::SELECT_SLICE) {
                None => {}
                Some(Ok(Preparation::Ready)) => return,
                Some(Ok(other)) => {
                    log::warn!("skin: play: its pending marker was not committed: {other:?}");
                    return;
                }
                Some(Err(e)) => {
                    log::warn!("skin: play: its pending marker failed: {}", game::Chain(&e));
                    return;
                }
            }
        }
    }

    /// The job cancelled and waited for to its thread's end while
    /// `end_run` stays false; once it turns true, given up within
    /// [`imports::STOP_WAIT`]. What it built is dropped.
    pub fn settle(&mut self, end_run: impl FnMut() -> bool) {
        if let Some(running) = self.job.take() {
            running.job.canceller().cancel();
            let _ = running.job.finish(|| false, end_run);
        }
    }
}

impl crate::play::PlayerRig<'_> {
    /// A chart chosen on the select screen: the kinds installed for
    /// another BGA setting than the live one re-imported from here
    /// ([`Reimport::at_choice`]), the installed play skin kept from now on
    /// as the rig's pending one.
    pub(crate) fn reimport_at_choice(&mut self) {
        let live = SkinSession::of(self.bga_session);
        let result = self.result_skin.fixed_session();
        let mut reimport = std::mem::take(&mut self.reimport);
        let play = reimport.at_choice(&self.render, live, result, || self.run_ends());
        self.reimport = reimport;
        if let PlayAtChoice::Pending(play) = play
            && self.pending.is_none()
        {
            self.pending = Some(imports::PendingSkin::new(play));
        }
    }

    /// The select screen's look at the re-imports: a fixed result skin's
    /// re-import for the live setting taken, and a decision skin's
    /// installed; the notices of refusals queued for the page.
    pub(crate) fn reimports_on_selection(&mut self) {
        let live = SkinSession::of(self.bga_session);
        if let Some(outcome) = self.reimport.take_result(live)
            && let Some(notice) = self.result_skin.reimported(outcome, live)
        {
            self.queue_notice(notice);
        }
        if let Some(notice) = self.reimport.install_decision(&self.render, live) {
            self.queue_notice(notice);
        }
    }

    /// The re-import a choice began, waited for until `until` in the
    /// attempt's preparation: the quit key cancels it and waits for its
    /// thread, the window's close and a thread's failure give it up within
    /// the stop bound; the adjustments are served meanwhile. `Some(true)`
    /// once it ended, `Some(false)` when a signal ended the attempt, `None`
    /// at `until`.
    pub(crate) fn poll_reimport(&mut self, until: Instant) -> Option<bool> {
        let mut adjust = self.adjust.take();
        let mut reimport = std::mem::take(&mut self.reimport);
        let rig = &*self;
        let ended = reimport.wait(
            until,
            || {
                crate::play::serve_adjustments(adjust.as_mut(), &rig.input, rig.controls.tuning());
                rig.controls.leaving()
            },
            || rig.run_ends(),
        );
        self.reimport = reimport;
        self.adjust = adjust;
        if !ended {
            return None;
        }
        Some(!(self.controls.leaving() || self.run_ends()))
    }

    /// The re-import a choice began, ended before a screen where no import
    /// runs (the practice page): waited for, the quit key cancelling it and
    /// waiting for its thread, the run's end giving it up within the stop
    /// bound. Whether one ran and the quit key is pending once it ended:
    /// the page it would leave is not opened, and the quit, left pending,
    /// leaves it.
    pub(crate) fn finish_reimport(&mut self) -> bool {
        let mut reimport = std::mem::take(&mut self.reimport);
        let ran = reimport.running();
        let rig = &*self;
        while !reimport.wait(
            Instant::now() + Duration::from_secs(1),
            || rig.controls.leaving(),
            || rig.run_ends(),
        ) {}
        self.reimport = reimport;
        ran && self.controls.leaving()
    }

    /// `line` queued for the select screen's page, once, as the system
    /// sounds' notices are ([`crate::play::take_notices`]).
    pub(crate) fn queue_notice(&self, line: String) {
        self.system_notices
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(line);
    }
}

/// The notice and log line of `kind`'s refused re-import, which keeps its
/// installation.
pub fn kept(kind: ScreenKind, why: &str) -> String {
    let line = format!(
        "skin: {}: its re-import was refused, the skin kept: {why}",
        imports::name(kind)
    );
    println!("{line}");
    log::warn!("{line}");
    let screen = match kind {
        ScreenKind::Play => Label::ScreenPlay,
        ScreenKind::Selection => Label::ScreenSelection,
        ScreenKind::Decision => Label::ScreenDecision,
        ScreenKind::Result => Label::ScreenResult,
    };
    Message::SkinKept { screen, why }.text()
}

#[cfg(test)]
pub(crate) mod tests;
