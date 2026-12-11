//! The seam between a configured skin (`player.toml` `[skins.<kind>]`) and
//! the render thread (design.md "beatoraja Lua Skins", "Screen skins"): a
//! kind's build from its choice to a bundle, the thread a build runs on,
//! and the reports of its outcome.
//!
//! - [`build`] is a pure function of its inputs: the folder, the header,
//!   the configuration named against it, the import, the atlas and the
//!   bundle, with its text producer only when the skin has rasterized
//!   text. It installs nothing. A Lua play skin whose base import reads a
//!   chart fact ends pending ([`KindOutcome::Pending`]), with what each
//!   attempt's [`specialize`] starts from; [`facts`] derives an attempt's
//!   facts.
//! - [`run_job`] runs one job on a spawned `skin-import` thread with owned
//!   inputs. A completed outcome is returned only once the thread has
//!   ended, so every VM of the job is dropped. Cancelling the attempt
//!   cancels the job and waits for its thread's end without a bound;
//!   ending the run cancels it and waits at most [`STOP_WAIT`], and a job
//!   past it is abandoned to the process's exit, its late outcome dropped
//!   on its own thread. [`run_cancellable`] is it with the run's end
//!   only.
//! - [`startup`] imports and selects each configured kind of a launch
//!   path, one kind after another, before the first screen.
//! - The reports: the stdout line of each kind ([`line`]), the log's
//!   summary of an installed skin ([`log_installed`]), and the select
//!   screen's notice of a screen kind other than play ([`notice`]).
//!
//! Skins are imported at startup only, but for a pending play skin,
//! built for each attempt that its kept specialization does not fit
//! ([`PendingSkin`]); startup marks it pending on the render thread.

use std::fmt::Write as _;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use game::{Chain, Preparation, SkinChoice, SkinChoices};
use render::{ClipTable, DefaultFont, OutlineError, OutlineText, SkinBundle};
use skin_beatoraja::{
    Cancel, Config, Definition, Fact, FactDeps, FactId, Header, ImportError, ImportFacts, Imported,
    LuaHeader, LuaOutcome, LuaUsage, Note, NoteLoc, Report, Rule, Usage,
};
use skin_model::{AtlasLimits, FontReader, Layout, Root, ScreenKind, Side, Skin};

use crate::log_file;
use crate::reimport::Installed;
use crate::render_side::{RenderLink, SELECT_SLICE};
use crate::screens::ScriptSlot;
use crate::ui_text::{Label, Message};

pub mod facts;

/// How long a stopped job is waited for before it is abandoned: the
/// background work's stop bound.
pub const STOP_WAIT: Duration = crate::shelf::STOP_TIMEOUT;

/// The refusal of a job that panicked: the panic is caught on its thread
/// and sent as this.
pub const PANICKED: &str = "import failed";
/// The refusal of a job whose thread ended without sending its outcome.
pub const ENDED: &str = "import thread ended";
/// The refusal of a job stopped between its phases.
pub const STOPPED: &str = "the import was stopped";

/// What a build packs for: the renderer's atlas limits and the window's
/// target size, and where the default font of rasterized text comes from.
#[derive(Clone, Copy, Debug)]
pub struct ImportTarget {
    pub limits: AtlasLimits,
    pub size: [u32; 2],
    /// The default font ([`DefaultFont::runtime`] in production), read only
    /// for a skin with rasterized text.
    pub default_font: fn() -> Result<Arc<DefaultFont>, OutlineError>,
}

/// How a kind's build ended.
#[derive(Debug)]
pub enum KindOutcome {
    /// Built: the bundle to select, the import's report, and the
    /// selection screen's runtime, if its callbacks need one
    /// (docs/stage3.md S7-07).
    Bundle(Arc<SkinBundle>, Summary, ScriptSlot),
    /// Refused, with the located reason: nothing is selected.
    Refused(String),
    /// A Lua play skin whose base import read a fact the base snapshot
    /// has pending: what each attempt's [`specialize`] starts from, and
    /// the base import's report.
    Pending(Arc<PendingPlay>, PendingNote),
    /// A Lua result skin whose base import read a fact the base snapshot
    /// has pending: what each image stage and layout starts from
    /// ([`crate::result_skin`]), and the base import's report.
    ResultPending(Arc<crate::result_skin::PendingResult>, PendingNote),
}

/// A play skin built for each attempt ([`specialize`]): what it is built
/// from, and the target startup packed for. Owned, with no Lua state.
pub struct PendingPlay {
    source: PlaySource,
    target: ImportTarget,
}

/// What a [`PendingPlay`] is built from.
enum PlaySource {
    /// A Lua play skin whose base import read a chart fact: the header
    /// pass's result and the configuration named against its header, its
    /// BGA setting the attempt's ([`SkinSession`]).
    Lua {
        header: Box<LuaHeader>,
        config: Config,
    },
    /// A play skin installed for every chart, re-imported whole by
    /// `build` from `choice` for a BGA setting other than the one it was
    /// installed with (design.md "beatoraja Lua Skins", installation and
    /// specialization); `base` is the installation, kept for its own
    /// setting, and `staged` the last specialization the render thread
    /// staged an attempt with, if another: what a refused re-import keeps,
    /// else `base`.
    Installed {
        choice: SkinChoice,
        build: Build,
        base: Box<Specialization>,
        staged: Option<Box<Specialization>>,
    },
}

impl std::fmt::Debug for PendingPlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let source = match &self.source {
            PlaySource::Lua { .. } => "lua",
            PlaySource::Installed { .. } => "installed",
        };
        f.debug_struct("PendingPlay")
            .field("source", &source)
            .finish_non_exhaustive()
    }
}

impl PendingPlay {
    /// The play skin `base` installed at startup from `choice` with its
    /// session, re-imported by `build` for another BGA setting, packed for
    /// `target`.
    pub fn installed(
        choice: SkinChoice,
        build: Build,
        base: Specialization,
        target: ImportTarget,
    ) -> Self {
        Self {
            source: PlaySource::Installed {
                choice,
                build,
                base: Box::new(base),
                staged: None,
            },
            target,
        }
    }

    /// The skin a refused re-import keeps: the last specialization the
    /// render thread staged an attempt with, else the installation; `None`
    /// for a Lua skin, whose refusal refuses the attempt.
    fn working(&self) -> Option<&Specialization> {
        match &self.source {
            PlaySource::Installed { base, staged, .. } => Some(staged.as_deref().unwrap_or(base)),
            PlaySource::Lua { .. } => None,
        }
    }

    /// The installation, when its bundle is `bundle`.
    fn installation(&self, bundle: &Arc<SkinBundle>) -> Option<&Specialization> {
        match &self.source {
            PlaySource::Installed { base, .. } if Arc::ptr_eq(&base.bundle, bundle) => Some(base),
            _ => None,
        }
    }

    /// Whether `s` is this installed skin's re-import, not a skin a
    /// refusal keeps: a refusal of its staging keeps that skin instead
    /// (design.md "beatoraja Lua Skins", re-import at a choice).
    pub fn reimports(&self, s: &Specialization) -> bool {
        let PlaySource::Installed { base, .. } = &self.source else {
            return false;
        };
        s.kept.is_none()
            && !Arc::ptr_eq(&base.bundle, &s.bundle)
            && self
                .working()
                .is_some_and(|w| !Arc::ptr_eq(&w.bundle, &s.bundle))
    }

    /// This installed skin with `s`, staged with an attempt, as what a
    /// refused re-import keeps; `None` for a Lua skin, or when `s` is
    /// already that skin.
    fn with_staged(&self, s: &Specialization) -> Option<Self> {
        let PlaySource::Installed {
            choice,
            build,
            base,
            ..
        } = &self.source
        else {
            return None;
        };
        if self
            .working()
            .is_some_and(|w| Arc::ptr_eq(&w.bundle, &s.bundle))
        {
            return None;
        }
        // The installation is kept anyway: `staged` holds another bundle
        // only.
        let staged = (!Arc::ptr_eq(&base.bundle, &s.bundle)).then(|| Box::new(s.clone()));
        Some(Self {
            source: PlaySource::Installed {
                choice: choice.clone(),
                build: Arc::clone(build),
                base: base.clone(),
                staged,
            },
            target: self.target,
        })
    }

    /// The session an installed skin's installation was imported with; a
    /// Lua skin's is never compared, so the default.
    pub fn base_session(&self) -> SkinSession {
        match &self.source {
            PlaySource::Installed { base, .. } => base.session,
            PlaySource::Lua { .. } => SkinSession::default(),
        }
    }

    /// The installation an installed skin keeps for `session`, its own:
    /// no job runs for it.
    fn base_for(&self, session: SkinSession) -> Option<&Specialization> {
        match &self.source {
            PlaySource::Installed { base, .. } if base.session == session => Some(base),
            _ => None,
        }
    }
}

/// What a pending base import reports: the fact that stopped it, and the
/// files and the sandbox's caps it used so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingNote {
    pub fact: FactId,
    pub dependencies: Vec<String>,
    pub usage: LuaUsage,
}

/// `fact` by name.
const fn fact_name(fact: FactId) -> &'static str {
    match fact {
        FactId::Autoplay => "autoplay",
        FactId::JudgeClass => "the chart's judgment class",
        FactId::PlayLevel => "the chart's play level",
        FactId::ChartTotal => "the chart's gauge total",
        FactId::ChartNotes => "the chart's note count",
        FactId::ResultNumber(_) | FactId::ResultOption(_) => "the result's values",
    }
}

impl PendingNote {
    /// The refusal of a skin that cannot be built before a chart is
    /// chosen, of a kind other than play, which has no specialization.
    pub fn refusal(&self) -> String {
        format!(
            "the skin reads {} as it is built, which is known only once a chart is \
             chosen; such skins are not installed yet",
            fact_name(self.fact)
        )
    }
}

/// A play skin built for an attempt's facts and session: the bundle, the
/// import's report, the facts it read and the session's BGA setting it
/// was built with, which together say whether it fits another attempt
/// ([`FactDeps::holds`], [`PendingSkin::kept_for`]). A clone shares the
/// bundle.
#[derive(Clone, Debug)]
pub struct Specialization {
    pub bundle: Arc<SkinBundle>,
    pub summary: Summary,
    pub facts: FactDeps,
    pub session: SkinSession,
    /// An installed skin's re-import refused for `session`, with why: the
    /// bundle is the last one staged with an attempt, else the
    /// installation, kept (design.md "beatoraja Lua Skins", re-import at a
    /// choice).
    pub kept: Option<String>,
}

/// A pending play skin as the game thread keeps it through the run: what
/// each specialization starts from, and the one specialization kept,
/// reused while its facts hold.
#[derive(Debug)]
pub struct PendingSkin {
    play: Arc<PendingPlay>,
    cached: Option<Specialization>,
    /// The kept specialization was built by a job of its own for the
    /// attempt to come ([`adopt`](Self::adopt)), not used yet: its first
    /// use reports the job that ran, not a reuse.
    adopted: bool,
    /// The notice of a refused re-import that kept the installation, once,
    /// for the select screen ([`take_notice`](Self::take_notice)).
    notice: Option<String>,
}

/// The play skin of an attempt at a pending play skin
/// ([`PendingSkin::attempt`]).
#[derive(Debug)]
pub enum ForAttempt {
    /// The specialization to prepare the attempt with.
    Ready(Arc<SkinBundle>),
    /// The attempt's quit, the window's close or a thread's failure came
    /// during the specialization: the attempt is cancelled.
    Cancelled,
    /// The skin cannot be built for the attempt, with the reason.
    Refused(String),
}

/// How a specialization's job ran, for its reports.
#[derive(Debug)]
pub enum Specialized {
    /// The kept specialization fits the attempt's facts: no job ran.
    Reused,
    /// A job ran, ending as the attempt's skin says.
    Ran,
}

impl ForAttempt {
    /// Prints and logs the attempt's skin, as it came `how`:
    /// `skin: play: specialized`, `skin: play: reused` or `skin: play:
    /// refused for the chart: <reason>`; nothing when cancelled.
    pub fn report(&self, how: &Specialized) {
        let line = match (self, how) {
            (Self::Ready(_), Specialized::Reused) => "skin: play: reused".to_owned(),
            (Self::Ready(_), Specialized::Ran) => "skin: play: specialized".to_owned(),
            (Self::Refused(why), _) => format!("skin: play: refused for the chart: {why}"),
            (Self::Cancelled, _) => return,
        };
        println!("{line}");
        log::info!("{line}");
    }
}

/// Logs how the render thread's preparation of an attempt with a
/// specialization ended (`answer`: staged and uploaded, refused,
/// cancelled, or the screen's failure) and the time `took` from the
/// request to its end.
pub fn log_staged(took: Duration, answer: Result<&Preparation, &crate::render_side::ScreenError>) {
    let ms = took.as_millis();
    match answer {
        Ok(Preparation::Ready) => log::info!("skin: play: staged with the attempt in {ms} ms"),
        Ok(Preparation::Refused(why)) => {
            log::info!("skin: play: its staging was refused in {ms} ms: {why}");
        }
        Ok(Preparation::Cancelled | Preparation::Missed) => {
            log::info!("skin: play: its staging was cancelled after {ms} ms");
        }
        Err(e) => log::info!("skin: play: its staging failed after {ms} ms: {}", Chain(e)),
    }
}

impl PendingSkin {
    /// `play`, no specialization kept yet.
    pub const fn new(play: Arc<PendingPlay>) -> Self {
        Self {
            play,
            cached: None,
            adopted: false,
            notice: None,
        }
    }

    /// The notice of a refused re-import that kept the installation, once.
    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    /// Notes `s`'s kept installation, if its re-import was refused: one
    /// line on stdout and in the log, and the select screen's notice.
    fn note_kept(&mut self, s: &Specialization) {
        if let Some(why) = &s.kept {
            self.notice = Some(crate::reimport::kept(ScreenKind::Play, why));
        }
    }

    /// The skin of an attempt with `facts` in `session` (design.md
    /// "beatoraja Lua Skins", import facts):
    ///
    /// - The specialization kept is reused while it holds for `facts`
    ///   ([`FactDeps::holds`]) and was built for `session`'s BGA setting,
    ///   and an installed skin's installation for its own setting: no job
    ///   and no Lua.
    /// - Else the one kept is dropped first, so at most the committed
    ///   bundle and one candidate exist, `wait` shows the wait, and
    ///   [`specialize`] runs on a job ([`run_job`]): `quit` (the attempt's
    ///   quit key) cancels it and waits for its thread's end, and
    ///   `end_run` (a close, a thread's failure) cancels it and waits at
    ///   most [`STOP_WAIT`]. Its specialization is kept, whatever signal
    ///   came, since it fits its facts.
    /// - Once either signal came the attempt is cancelled; a refusal,
    ///   a panic, a silent end or a thread that could not start refuses
    ///   it, with the reason.
    #[cfg(test)]
    pub fn attempt(
        &mut self,
        facts: ImportFacts,
        session: SkinSession,
        wait: impl FnOnce(),
        mut quit: impl FnMut() -> bool,
        mut end_run: impl FnMut() -> bool,
    ) -> (ForAttempt, Specialized) {
        match self.begin(facts, session, wait) {
            Begun::Ready(skin, how) => (skin, how),
            Begun::Running(mut job) => loop {
                if let Some(ran) = job.wait_until(None, &mut quit, &mut end_run) {
                    break (self.finish(&job, ran), Specialized::Ran);
                }
            },
        }
    }

    /// The specialization kept when it holds for `facts` and was built for
    /// `session`, or an installed skin's installation for its own session,
    /// shared: the one [`begin`](Self::begin) would reuse.
    pub fn kept_for(&self, facts: &ImportFacts, session: SkinSession) -> Option<Specialization> {
        self.kept(facts, session).cloned()
    }

    /// [`kept_for`](Self::kept_for), borrowed.
    fn kept(&self, facts: &ImportFacts, session: SkinSession) -> Option<&Specialization> {
        self.play.base_for(session).or_else(|| {
            self.cached
                .as_ref()
                .filter(|c| c.session == session && c.facts.holds(facts))
        })
    }

    /// What each specialization starts from, shared with a job.
    pub fn play(&self) -> Arc<PendingPlay> {
        Arc::clone(&self.play)
    }

    /// The kept specialization when its bundle is `bundle` and it is an
    /// installed skin's re-import, not a kept skin: what a refused staging
    /// replaces ([`staging_refused`](Self::staging_refused)).
    fn reimport_of(&self, bundle: &Arc<SkinBundle>) -> Option<&Specialization> {
        let working = self.play.working()?;
        self.cached.as_ref().filter(|c| {
            Arc::ptr_eq(&c.bundle, bundle)
                && c.kept.is_none()
                && !Arc::ptr_eq(&working.bundle, bundle)
        })
    }

    /// Whether a refusal of `bundle`'s staging keeps another skin
    /// ([`staging_refused`](Self::staging_refused)).
    pub fn falls_back(&self, bundle: &Arc<SkinBundle>) -> bool {
        self.reimport_of(bundle).is_some()
    }

    /// The render thread staged an attempt with `bundle`: when it is the
    /// kept specialization of an installed skin, a later refused re-import
    /// keeps it (design.md "beatoraja Lua Skins", re-import at a choice).
    pub fn staged(&mut self, bundle: &Arc<SkinBundle>) {
        let Some(s) = self
            .cached
            .as_ref()
            .filter(|c| Arc::ptr_eq(&c.bundle, bundle))
            .or_else(|| self.play.installation(bundle))
        else {
            return;
        };
        if let Some(play) = self.play.with_staged(s) {
            self.play = Arc::new(play);
        }
    }

    /// The render thread refused to stage an attempt with `bundle`, `why`:
    /// when it is an installed skin's re-import, the skin staged last (else
    /// the installation) is kept for its setting as a refused re-import
    /// is, noted once, and returned for the attempt to be staged with;
    /// otherwise `None`, and the refusal refuses the attempt.
    pub fn staging_refused(
        &mut self,
        bundle: &Arc<SkinBundle>,
        why: &str,
    ) -> Option<Arc<SkinBundle>> {
        let session = self.reimport_of(bundle)?.session;
        let keep = self.play.working()?;
        let kept = Specialization {
            session,
            kept: Some(why.to_owned()),
            ..keep.clone()
        };
        let bundle = Arc::clone(&kept.bundle);
        self.note_kept(&kept);
        self.cached = Some(kept);
        Some(bundle)
    }

    /// `s`, built by a job of its own (the decision screen's early
    /// specialization) `took` after its start, kept as this skin's one
    /// specialization: logged as [`finish`](Self::finish) logs one, the
    /// one kept before dropped.
    pub fn adopt(&mut self, s: Specialization, took: Duration) {
        let atlas = Atlas {
            texels: s.bundle.atlas_texels(),
            side: s.bundle.side(),
        };
        log_specialized(&s.summary, &s.facts, took, atlas, log::logger());
        self.note_kept(&s);
        self.cached = Some(s);
        self.adopted = true;
    }

    /// [`attempt`](Self::attempt)'s start: the kept specialization when it
    /// holds, else, once `wait` showed the wait, its job started and
    /// returned at once ([`Begun::Running`]), to be waited for
    /// ([`Specializing::wait_until`]) and finished
    /// ([`finish`](Self::finish)).
    pub fn begin(
        &mut self,
        facts: ImportFacts,
        session: SkinSession,
        wait: impl FnOnce(),
    ) -> Begun {
        let adopted = std::mem::take(&mut self.adopted);
        if let Some(kept) = self.kept(&facts, session) {
            let how = if adopted {
                Specialized::Ran
            } else {
                Specialized::Reused
            };
            return Begun::Ready(ForAttempt::Ready(Arc::clone(&kept.bundle)), how);
        }
        drop(self.cached.take());
        wait();
        let play = Arc::clone(&self.play);
        let from = Instant::now();
        let job = Specializing {
            from,
            signaled: std::cell::Cell::new(false),
            job: None,
        };
        match spawn_job(move |cancel: &Cancel| specialize(&play, &facts, session, cancel)) {
            Ok(j) => Begun::Running(Box::new(Specializing {
                job: Some(j),
                ..job
            })),
            Err(why) => Begun::Ready(self.finish(&job, Ran::Refused(why)), Specialized::Ran),
        }
    }

    /// The attempt's skin from its specialization `job`'s outcome `ran`
    /// ([`attempt`](Self::attempt)), the specialization kept whatever
    /// signal came.
    pub fn finish(
        &mut self,
        job: &Specializing,
        ran: Ran<Result<Specialization, String>>,
    ) -> ForAttempt {
        let took = job.from.elapsed();
        let signaled = &job.signaled;
        let skin = match ran {
            Ran::Done(Ok(s)) => {
                let bundle = Arc::clone(&s.bundle);
                let atlas = Atlas {
                    texels: bundle.atlas_texels(),
                    side: bundle.side(),
                };
                log_specialized(&s.summary, &s.facts, took, atlas, log::logger());
                self.note_kept(&s);
                self.cached = Some(s);
                ForAttempt::Ready(bundle)
            }
            Ran::Done(Err(why)) | Ran::Refused(why) => ForAttempt::Refused(format!(
                "the play skin cannot be built for this chart: {why}"
            )),
            Ran::Abandoned => ForAttempt::Cancelled,
        };
        if signaled.get() {
            ForAttempt::Cancelled
        } else {
            skin
        }
    }

    /// A specialization `job` no attempt waits for any more (its
    /// preparation superseded or discarded), settled as the attempt's quit
    /// settles it: cancelled and waited for to its thread's end without a
    /// bound, while `end_run` (a close, a thread's failure) is still asked;
    /// once it turns true, the job is given up within [`STOP_WAIT`] of it.
    /// Its outcome is kept as [`finish`](Self::finish) keeps it: a
    /// specialization only from a successful run.
    pub fn settle(&mut self, job: &mut Specializing, end_run: impl FnMut() -> bool) -> Settled {
        // Without a deadline the wait returns only with the job's end; a
        // job that never started has nothing to wait for.
        let Some(ran) = job.wait_until(None, || true, end_run) else {
            return Settled::Ended;
        };
        let settled = if matches!(ran, Ran::Abandoned) {
            Settled::Abandoned
        } else {
            Settled::Ended
        };
        let _ = self.finish(job, ran);
        settled
    }
}

/// How a job no attempt waits for any more was settled
/// ([`PendingSkin::settle`], [`crate::result_skin::ResultSkin::settle_image_stage`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settled {
    /// Its thread ended and was joined. The run may still be ending.
    Ended,
    /// The run's end came during the wait, and the thread had not ended
    /// within [`STOP_WAIT`] of it: it is left to the process's exit.
    Abandoned,
}

/// How [`PendingSkin::begin`] began.
pub enum Begun {
    /// The attempt's skin is known at once: reused, or refused before a job
    /// could start.
    Ready(ForAttempt, Specialized),
    /// The specialization's job runs.
    Running(Box<Specializing>),
}

/// A specialization's job in flight ([`PendingSkin::begin`]).
pub struct Specializing {
    /// When it was begun.
    from: Instant,
    /// A quit or the run's end came while it ran: the attempt is
    /// cancelled.
    signaled: std::cell::Cell<bool>,
    job: Option<Job<Result<Specialization, String>>>,
}

impl Specializing {
    /// Whether its job's thread has ended, its outcome not yet taken
    /// (tests).
    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn finished(&self) -> bool {
        self.job
            .as_ref()
            .and_then(|j| j.handle.as_ref())
            .is_some_and(thread::JoinHandle::is_finished)
    }

    /// [`Job::wait_until`]: `quit` (the attempt's quit key) cancels it and
    /// waits for its thread's end; `end_run` cancels it and waits at most
    /// [`STOP_WAIT`]. `None` at `until` with no outcome and no signal.
    pub fn wait_until(
        &mut self,
        until: Option<Instant>,
        mut quit: impl FnMut() -> bool,
        mut end_run: impl FnMut() -> bool,
    ) -> Option<Ran<Result<Specialization, String>>> {
        let signaled = &self.signaled;
        let job = self.job.as_mut()?;
        job.wait_until(
            until,
            || {
                let seen = quit();
                signaled.set(signaled.get() || seen);
                seen
            },
            || {
                let seen = end_run();
                signaled.set(signaled.get() || seen);
                seen
            },
        )
    }
}

/// An import's report as the log shows it: the definition files read, the
/// file choices by name, the counters and the notes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// The definition files read, the entry first.
    pub sources: Vec<String>,
    /// Each file choice decided: its name, the candidate taken and how.
    pub files: Vec<ChosenFile>,
    pub usage: Usage,
    pub notes: Vec<Note>,
    /// Notes the import counted only.
    pub suppressed: u32,
    /// The chart layer given up because the atlas could not hold it
    /// ([`Skin::fit_chart_layer`]): the plan's refusal with it. The chart's
    /// images are then absent with this skin (S10-12 design D-chart-5).
    /// Logged as a config line before the notes.
    pub chart_layer: Option<String>,
}

/// A file choice's outcome, by the header's names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChosenFile {
    /// The choice's name, or `#<index>` when it has none.
    pub choice: String,
    /// The candidate taken; `None` when its files are missing.
    pub candidate: Option<String>,
    pub rule: Rule,
}

impl Summary {
    /// `report`, its file choices read against `header`, the header it
    /// was imported with.
    fn of(report: Report, header: &Header) -> Self {
        let files = report
            .files
            .iter()
            .map(|f| {
                let spec = header.files.get(usize::from(f.choice));
                ChosenFile {
                    choice: spec
                        .and_then(|s| s.name.clone())
                        .unwrap_or_else(|| format!("#{}", f.choice)),
                    candidate: f
                        .candidate
                        .and_then(|c| spec.and_then(|s| s.candidates.get(usize::from(c)).cloned())),
                    rule: f.rule,
                }
            })
            .collect();
        Self {
            sources: report.sources,
            files,
            usage: report.usage,
            notes: report.notes,
            suppressed: report.suppressed,
            chart_layer: None,
        }
    }

    /// Where `at` lies: `<file>:<line>:<col>`.
    fn locate(&self, at: NoteLoc) -> String {
        let file = self
            .sources
            .get(usize::from(at.source))
            .map_or("?", String::as_str);
        format!("{file}:{}:{}", at.line, at.col)
    }
}

/// The settings' name of `kind`, as its `[skins.<kind>]` table has it.
pub const fn name(kind: ScreenKind) -> &'static str {
    match kind {
        ScreenKind::Play => "play",
        ScreenKind::Selection => "selection",
        ScreenKind::Decision => "decision",
        ScreenKind::Result => "result",
    }
}

/// What a skin's import reads of the session, fixed for it: whether it
/// plays automatically, `player.toml`'s `[bga] mode`, which options 40
/// and 41 and selection's image index 72 read with it, and `[bga] expand`
/// (design.md "Differences from the source", BGA setting).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkinSession {
    pub autoplay: bool,
    pub bga: game::BgaMode,
    pub expand: game::BgaExpand,
}

impl SkinSession {
    /// The session `bga` fixes: its autoplay, and its BGA setting.
    #[must_use]
    pub const fn of(bga: game::BgaSession) -> Self {
        Self {
            autoplay: bga.autoplay,
            bga: bga.settings.mode,
            expand: bga.settings.expand,
        }
    }

    /// The BGA setting as the import reads it.
    #[must_use]
    pub const fn bga(self) -> skin_beatoraja::Bga {
        skin_beatoraja::Bga {
            mode: match self.bga {
                game::BgaMode::On => skin_beatoraja::BgaMode::On,
                game::BgaMode::Autoplay => skin_beatoraja::BgaMode::Autoplay,
                game::BgaMode::Off => skin_beatoraja::BgaMode::Off,
            },
            autoplay: self.autoplay,
            expand: match self.expand {
                game::BgaExpand::Full => skin_beatoraja::BgaExpand::Full,
                game::BgaExpand::KeepAspect => skin_beatoraja::BgaExpand::KeepAspect,
                game::BgaExpand::Off => skin_beatoraja::BgaExpand::Off,
            },
        }
    }
}

/// Builds kind `kind`'s skin from `choice` for `target` in `session`,
/// asking `cancel` between its phases, in its Lua passes and in its
/// atlas. A pure function of its inputs: it installs nothing.
///
/// 1. The folder: `choice.root`, the user's own absolute choice, must be
///    an existing folder; it is not checked as a name.
/// 2. The header: `choice.entry`, Lua when it ends in `.luaskin` or `.lua`,
///    else JSON, read under the folder's name and containment rules, as
///    every file the skin names is. A skin of another kind refuses.
/// 3. The configuration: each option and file choice by name, against the
///    header; an unknown name refuses; and the session's BGA setting.
/// 4. The import, Lua against the base facts. A Lua play skin reading a chart fact
///    ends pending, built for each attempt ([`specialize`]); a Lua skin of
///    another kind reading one refuses.
/// 5. The pack ([`pack`]).
pub fn build(
    kind: ScreenKind,
    choice: &SkinChoice,
    session: SkinSession,
    target: &ImportTarget,
    cancel: &Cancel,
) -> KindOutcome {
    built(kind, choice, session, target, cancel).unwrap_or_else(KindOutcome::Refused)
}

/// The header pass's result, by format.
enum Pass {
    Json(Definition, Header),
    Lua(LuaHeader),
}

impl Pass {
    fn header(&self) -> &Header {
        match self {
            Self::Json(_, h) => h,
            Self::Lua(h) => h.header(),
        }
    }
}

/// [`STOPPED`] once `cancel` is cancelled.
fn stopped(cancel: &Cancel) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err(STOPPED.to_owned())
    } else {
        Ok(())
    }
}

/// JSON skin `def`, read with `header`, imported into `kind` with
/// `config`, observing `cancel` as a Lua pass does: a stop during its
/// work, a song list's image validation among it, ends it.
fn import_json(
    mut def: Definition,
    header: &Header,
    config: &Config,
    kind: ScreenKind,
    cancel: &Cancel,
) -> Result<Imported, ImportError> {
    def.observe(cancel.clone());
    skin_beatoraja::import(&mut def, header, config, kind)
}

fn built(
    kind: ScreenKind,
    choice: &SkinChoice,
    session: SkinSession,
    target: &ImportTarget,
    cancel: &Cancel,
) -> Result<KindOutcome, String> {
    let stopped = || stopped(cancel);
    let text = |e: &ImportError| Chain(e).to_string();
    // 1. The folder.
    Root::new(&choice.root).map_err(|e| {
        format!(
            "the skin folder {} cannot be used: {}",
            choice.root.display(),
            Chain(&e)
        )
    })?;
    stopped()?;
    // 2. The header.
    let root = choice.root.as_path();
    let lua = {
        let entry = choice.entry.to_ascii_lowercase();
        entry.ends_with(".luaskin") || entry.ends_with(".lua")
    };
    let pass = if lua {
        Pass::Lua(
            skin_beatoraja::read_lua_header(root, &choice.entry, cancel).map_err(|e| text(&e))?,
        )
    } else {
        let (def, header) =
            skin_beatoraja::read_header(root, &choice.entry).map_err(|e| text(&e))?;
        Pass::Json(def, header)
    };
    let found = pass.header().kind;
    if found != kind {
        return Err(text(&ImportError::Slot {
            at: None,
            slot: kind,
            found,
        }));
    }
    stopped()?;
    // 3. The configuration.
    let mut config = config(pass.header(), choice)?;
    config.bga = session.bga();
    // 4. The import.
    let header = pass.header().clone();
    // A selection or result skin keeps its configured VM for the callbacks
    // only its runtime runs (docs/stage3.md S7-07).
    let mut script = ScriptSlot::default();
    let imported: Result<Imported, ImportError> = match pass {
        Pass::Json(def, _) => import_json(def, &header, &config, kind, cancel),
        Pass::Lua(h) => {
            let facts = ImportFacts::base(kind, Fact::Known(session.autoplay));
            let outcome = if matches!(kind, ScreenKind::Selection | ScreenKind::Result) {
                h.import_runtime(&config, &facts, cancel, crate::screens::FRAME_BUDGET)
            } else {
                h.import(&config, &facts, cancel)
            };
            match outcome {
                Ok(LuaOutcome::Imported(i)) => {
                    script = ScriptSlot::staged(i.runtime);
                    Ok(i.imported)
                }
                Ok(LuaOutcome::Pending(p)) => {
                    let note = PendingNote {
                        fact: p.pending,
                        dependencies: p.dependencies,
                        usage: p.usage,
                    };
                    // A result skin is laid out per attempt and view
                    // (design D10, D11, D13).
                    if kind == ScreenKind::Result {
                        let root = Root::new(&choice.root).map_err(|e| Chain(&e).to_string())?;
                        let pending =
                            crate::result_skin::PendingResult::new(h, config, *target, &root);
                        return Ok(KindOutcome::ResultPending(Arc::new(pending), note));
                    }
                    // Only play's and the result's facts are given per
                    // attempt: another kind's pending fact refuses.
                    if kind != ScreenKind::Play {
                        return Err(note.refusal());
                    }
                    let pending = PendingPlay {
                        source: PlaySource::Lua {
                            header: Box::new(h),
                            config,
                        },
                        target: *target,
                    };
                    return Ok(KindOutcome::Pending(Arc::new(pending), note));
                }
                Err(e) => Err(e),
            }
        }
    };
    let imported = imported.map_err(|e| text(&e))?;
    stopped()?;
    // 5. The pack.
    let (bundle, summary) = pack(imported, &header, target, cancel)?;
    Ok(KindOutcome::Bundle(bundle, summary, script))
}

/// Builds `pending` for an attempt's `facts` in `session`, asking `cancel`
/// between its phases, in its Lua pass and in its atlas. A Lua skin's
/// configured pass runs from the header pass's state
/// ([`LuaHeader::import`]) with `session`'s BGA setting, then the pack for
/// the target startup took ([`pack`]); an installed skin is re-imported
/// whole for `session` ([`build`]), its installation returned for its own
/// session and, kept with why, when the re-import is refused. A pure
/// function of its inputs, the skin's files included: it installs nothing.
///
/// # Errors
///
/// The located reason the import or the pack refuses, and a read of a
/// fact `facts` leaves pending; an installed skin's only once `cancel` is
/// cancelled.
pub fn specialize(
    pending: &PendingPlay,
    facts: &ImportFacts,
    session: SkinSession,
    cancel: &Cancel,
) -> Result<Specialization, String> {
    let (header, config) = match &pending.source {
        PlaySource::Lua { header, config } => (header, config),
        PlaySource::Installed {
            choice,
            build,
            base,
            staged,
        } => {
            let keep = staged.as_deref().unwrap_or(base);
            return reimported(choice, build, base, keep, session, &pending.target, cancel);
        }
    };
    let mut config = config.clone();
    config.bga = session.bga();
    let imported = match header.import(&config, facts, cancel) {
        Ok(LuaOutcome::Imported(i)) => i,
        Ok(LuaOutcome::Pending(p)) => {
            return Err(format!(
                "the skin reads {}, which the attempt's facts leave pending",
                fact_name(p.pending)
            ));
        }
        Err(e) => return Err(Chain(&e).to_string()),
    };
    stopped(cancel)?;
    let (bundle, summary) = pack(imported.imported, header.header(), &pending.target, cancel)?;
    Ok(Specialization {
        bundle,
        summary,
        facts: imported.facts,
        session,
        kept: None,
    })
}

/// The installed play skin `base` re-imported by `build` from `choice`
/// for `session`: `base` itself for its own session; built, a
/// specialization for every chart; refused, or reading a chart fact,
/// `keep` (the last skin staged with an attempt) kept with why.
///
/// # Errors
///
/// [`STOPPED`] once `cancel` is cancelled.
fn reimported(
    choice: &SkinChoice,
    build: &Build,
    base: &Specialization,
    keep: &Specialization,
    session: SkinSession,
    target: &ImportTarget,
    cancel: &Cancel,
) -> Result<Specialization, String> {
    if base.session == session {
        return Ok(base.clone());
    }
    let why = match build(ScreenKind::Play, choice, session, target, cancel) {
        KindOutcome::Bundle(bundle, summary, _) => {
            return Ok(Specialization {
                bundle,
                summary,
                facts: FactDeps {
                    scene: ScreenKind::Play,
                    reads: Vec::new(),
                },
                session,
                kept: None,
            });
        }
        KindOutcome::Refused(why) => why,
        KindOutcome::Pending(_, note) | KindOutcome::ResultPending(_, note) => note.refusal(),
    };
    stopped(cancel)?;
    Ok(Specialization {
        session,
        kept: Some(why),
        ..keep.clone()
    })
}

/// The pack of `imported`, imported with `header`: the variant for
/// `target`, the atlas within its limits, and the bundle, with its text
/// producer only when the skin has rasterized text; `cancel` asked
/// between its phases and in the atlas.
fn pack(
    imported: Imported,
    header: &Header,
    target: &ImportTarget,
    cancel: &Cancel,
) -> Result<(Arc<SkinBundle>, Summary), String> {
    let mut summary = Summary::of(imported.report, header);
    let mut skin = imported.skin;
    let variant = skin.variant(target.size, &Layout::AUTHOR);
    summary.chart_layer = plan_layers(&mut skin, variant, target.limits).1;
    let atlas = skin
        .atlas(variant, target.limits, &|| cancel.is_cancelled())
        .map_err(|e| format!("the atlas cannot be built: {}", Chain(&e)))?;
    let bundle = bundle_of(skin, imported.scratch, atlas, target, cancel)?;
    Ok((bundle, summary))
}

/// The layers `skin`'s atlas of `variant` keeps after its pages within
/// `limits`: the one decision every pack and plan of an imported skin
/// takes them from ([`skin_model::Skin::fit_chart_layer`]). A chart layer
/// that the limits refuse while the atlas without it fits is given up, so
/// the skin keeps its main presentation and its chart images draw absent;
/// the note says why. A selection skin keeps none: its images live in its
/// chart-image pool, made with its installation.
pub(crate) fn plan_layers(
    skin: &mut skin_model::Skin,
    variant: skin_model::Variant,
    limits: skin_model::AtlasLimits,
) -> (skin_model::KeptLayers, Option<String>) {
    let note = skin
        .fit_chart_layer(variant, limits)
        .map(|e| Chain(&e).to_string());
    if let Some(why) = &note {
        log::info!("skin: its chart layer is given up: {why}");
    }
    (skin.kept_layers(), note)
}

/// `skin` bundled with `atlas` (built from its sheet, or rebound to it):
/// its outline fonts read and its text producer made when it has
/// rasterized text, and the lanes laid out for `scratch`; `cancel` asked
/// between its phases.
///
/// # Errors
///
/// The located reason a font, the text or the bundle refuses.
pub(crate) fn bundle_of(
    skin: Skin,
    scratch: Option<Side>,
    atlas: skin_model::Atlas,
    target: &ImportTarget,
    cancel: &Cancel,
) -> Result<Arc<SkinBundle>, String> {
    let stopped = || stopped(cancel);
    stopped()?;
    let producer = if skin.has_outline_text() {
        let mut reader = FontReader::new(skin.sheet());
        let mut fonts = Vec::new();
        for i in skin.outline_fonts() {
            let bytes = reader
                .read(i)
                .map_err(|e| format!("a font cannot be read: {}", Chain(&e)))?;
            fonts.push((i, bytes));
            stopped()?;
        }
        let default = (target.default_font)()
            .map_err(|e| format!("the default font cannot be used: {}", Chain(&e)))?;
        let producer = OutlineText::new(&skin, fonts, &default)
            .map_err(|e| format!("the skin's text cannot be set: {}", Chain(&e)))?;
        Some(Arc::new(producer))
    } else {
        None
    };
    let scratch = scratch.unwrap_or(Side::Left);
    let bundle = SkinBundle::new(Arc::new(skin), atlas, ClipTable::default(), scratch)
        .map_err(|e| format!("the skin cannot be bundled: {}", Chain(&e)))?;
    let bundle = match producer {
        Some(p) => bundle
            .with_text(p)
            .map_err(|e| format!("the skin cannot be bundled: {}", Chain(&e)))?,
        None => bundle,
    };
    Ok(Arc::new(bundle))
}

/// `e` with its causes, as one line.
pub(crate) fn chain(e: &ImportError) -> String {
    Chain(e).to_string()
}

/// The configuration `choice` names against `header`: each named option's
/// item and each named file choice's candidate, the rest the header's
/// defaults ([`Config::defaults`]); no offsets.
///
/// # Errors
///
/// The first name the header does not have, named.
fn config(header: &Header, choice: &SkinChoice) -> Result<Config, String> {
    Config::named(
        header,
        choice.options.iter().map(|(o, i)| (o.as_str(), i.as_str())),
        choice.files.iter().map(|(f, c)| (f.as_str(), c.as_str())),
    )
}

/// How a job on its own thread ended, as [`run_job`] returns it.
#[derive(Debug)]
pub enum Ran<T> {
    /// The job's outcome, its thread ended.
    Done(T),
    /// No outcome, its thread ended: it panicked ([`PANICKED`]), ended
    /// without a message ([`ENDED`]), or could not start.
    Refused(String),
    /// The run ended, and the job's thread had not ended within
    /// [`STOP_WAIT`]: it is left to the process's exit, and its outcome,
    /// if it comes, is dropped there. Only while the run ends.
    Abandoned,
}

/// [`run_job`] with the run's end only: `stop` is the window's close.
pub fn run_cancellable<T: Send + 'static>(
    job: impl FnOnce(&Cancel) -> T + Send + 'static,
    stop: impl FnMut() -> bool,
) -> Ran<T> {
    run_job(job, || false, stop)
}

/// Runs `job` on a spawned `skin-import` thread with what it owns, the
/// calling thread waiting in [`SELECT_SLICE`] slices.
///
/// - Completion means the thread has ended: once the outcome is in, the
///   wait goes on until the thread has finished, then joins it.
/// - Once `cancel_attempt` turns true (the attempt's quit), the job is
///   cancelled and the wait goes on, without a bound, until its thread
///   ends; it never abandons the job. `end_run` is still asked meanwhile.
/// - Once `end_run` turns true (the window closing, a thread's failure),
///   before or after `cancel_attempt`, the job is cancelled and the thread
///   waited for at most [`STOP_WAIT`] from then, an outcome already
///   received included; past it, [`Ran::Abandoned`].
/// - A panic in `job` is caught on its thread and sent as
///   [`PANICKED`]; a thread that ends without sending is [`ENDED`]; a
///   thread that cannot start refuses at once.
///
/// [`STOP_WAIT`] bounds the job's body, up to the thread's
/// `is_finished`; the join after it is not bounded. A thread whose
/// thread-local destructors block would hold it, which no job here has
/// (waiting on the native thread's end needs platform calls).
///
/// Under dev-tools, each job started counts in [`jobs_started`] and each
/// join in [`jobs_joined`]: a job that could not start counts in
/// neither, and an abandoned one only in the first.
pub fn run_job<T: Send + 'static>(
    job: impl FnOnce(&Cancel) -> T + Send + 'static,
    cancel_attempt: impl FnMut() -> bool,
    end_run: impl FnMut() -> bool,
) -> Ran<T> {
    match spawn_job(job) {
        Ok(j) => j.finish(cancel_attempt, end_run),
        Err(why) => Ran::Refused(why),
    }
}

/// A job on its own `skin-import` thread ([`spawn_job`]), polled without
/// blocking ([`Job::poll`]) or waited for ([`Job::finish`]).
pub struct Job<T> {
    cancel: Cancel,
    rx: mpsc::Receiver<Result<T, &'static str>>,
    handle: Option<thread::JoinHandle<()>>,
    outcome: Option<Ran<T>>,
    /// The attempt's quit came: the job is cancelled and waited for to its
    /// thread's end ([`wait_until`](Self::wait_until)).
    attempt_cancelled: bool,
    /// The run's end came: the job is cancelled and given up at this time.
    stop_by: Option<Instant>,
    /// The tally of the test thread that started it (tests).
    #[cfg(test)]
    tally: Arc<tests::Tally>,
}

/// Starts `job` on a spawned `skin-import` thread, its panic caught and
/// sent as [`PANICKED`].
///
/// # Errors
///
/// Why the thread could not start.
pub fn spawn_job<T: Send + 'static>(
    job: impl FnOnce(&Cancel) -> T + Send + 'static,
) -> Result<Job<T>, String> {
    spawn_job_with(job, || {})
}

/// [`spawn_job`] with `on_sent` called once on the job's thread right after
/// its send, before the thread ends, so the job's owner can be woken to
/// take the outcome ([`Job::received`] holds from then on while the
/// outcome is unclaimed, and [`Job::poll`] gives it once the thread has
/// ended). The call follows the send attempt whatever it did: past an
/// abandonment the send fails and the outcome is dropped before the call.
/// A panic payload whose drop panics ends the thread without a send and
/// without the call.
///
/// # Errors
///
/// Why the thread could not start.
pub fn spawn_job_with<T: Send + 'static>(
    job: impl FnOnce(&Cancel) -> T + Send + 'static,
    on_sent: impl FnOnce() + Send + 'static,
) -> Result<Job<T>, String> {
    spawn_job_completing(job, |_| {}, on_sent)
}

/// [`spawn_job_with`] with `on_outcome` called once on the job's thread
/// with the outcome as it is sent, at the catch boundary: after the job
/// returned or its panic was caught (sent as [`PANICKED`]), before the
/// send and `on_sent`. Every outcome the job's owner would receive goes
/// through it, so an owner that publishes it elsewhere (the decision
/// screen's early gate) misses none.
///
/// # Errors
///
/// Why the thread could not start; `on_outcome` is then not called.
pub fn spawn_job_completing<T: Send + 'static>(
    job: impl FnOnce(&Cancel) -> T + Send + 'static,
    on_outcome: impl FnOnce(&Result<T, &'static str>) + Send + 'static,
    on_sent: impl FnOnce() + Send + 'static,
) -> Result<Job<T>, String> {
    spawn_job_cancelled_by(Cancel::new(), job, on_outcome, on_sent)
}

/// [`spawn_job_completing`] with `cancel`, made and shared by the caller
/// before the thread exists (the decision screen's early gate registers it
/// with the reveal word first, so a reveal from then on cancels the job
/// before its first check).
///
/// # Errors
///
/// Why the thread could not start; `on_outcome` is then not called.
pub fn spawn_job_cancelled_by<T: Send + 'static>(
    cancel: Cancel,
    job: impl FnOnce(&Cancel) -> T + Send + 'static,
    on_outcome: impl FnOnce(&Result<T, &'static str>) + Send + 'static,
    on_sent: impl FnOnce() + Send + 'static,
) -> Result<Job<T>, String> {
    let (tx, rx) = mpsc::sync_channel::<Result<T, &'static str>>(1);
    let theirs = cancel.clone();
    let body = move || {
        #[cfg(test)]
        let _worker = tests::WorkerEnd;
        let sent = match panic::catch_unwind(AssertUnwindSafe(|| {
            #[cfg(test)]
            tests::panic_if_armed();
            job(&theirs)
        })) {
            Ok(outcome) => Ok(outcome),
            Err(payload) => {
                // Dropped before the send: a payload whose drop panics
                // ends the thread without a message.
                drop(payload);
                Err(PANICKED)
            }
        };
        on_outcome(&sent);
        // Past an abandonment nobody receives: the outcome is dropped
        // here, on this thread.
        let _ = tx.send(sent);
        on_sent();
        #[cfg(test)]
        tests::exit_gate();
    };
    let handle = spawn(body).map_err(|e| format!("the import thread cannot start: {e}"))?;
    #[cfg(feature = "dev-tools")]
    JOBS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    Ok(Job {
        cancel,
        rx,
        handle: Some(handle),
        outcome: None,
        attempt_cancelled: false,
        stop_by: None,
        #[cfg(test)]
        tally: tests::spawning(),
    })
}

impl<T> Job<T> {
    /// The outcome once it is in and the thread has ended and been
    /// joined; `None` meanwhile. It does not block.
    pub fn poll(&mut self) -> Option<Ran<T>> {
        if !self.received() || self.handle.as_ref().is_some_and(|h| !h.is_finished()) {
            return None;
        }
        self.join();
        self.outcome.take()
    }

    /// Whether the outcome is in: sent, or the thread ended without one.
    /// [`poll`](Self::poll) takes it once the thread has ended. It does
    /// not block.
    pub fn received(&mut self) -> bool {
        if self.outcome.is_none() {
            match self.rx.try_recv() {
                Ok(Ok(done)) => self.outcome = Some(Ran::Done(done)),
                Ok(Err(why)) => self.outcome = Some(Ran::Refused(why.to_owned())),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.outcome = Some(Ran::Refused(ENDED.to_owned()));
                }
                Err(mpsc::TryRecvError::Empty) => return false,
            }
        }
        true
    }

    /// The job's cancel, shared: cancelling it stops the job as a quit
    /// would, without a wait.
    pub fn canceller(&self) -> Cancel {
        self.cancel.clone()
    }

    /// Whether the attempt's quit or the run's end came during a wait
    /// ([`wait_until`](Self::wait_until)): the job was cancelled.
    pub const fn signaled(&self) -> bool {
        self.attempt_cancelled || self.stop_by.is_some()
    }

    fn join(&mut self) {
        if let Some(h) = self.handle.take() {
            let _ = h.join();
            #[cfg(test)]
            self.tally.joined();
            #[cfg(feature = "dev-tools")]
            JOINED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Waits in [`SELECT_SLICE`] slices for the outcome and the thread's
    /// end, then joins it. Once `cancel_attempt` turns true the job is
    /// cancelled and the wait goes on, without a bound, until its thread
    /// ends; once `end_run` turns true, before or after, the job is
    /// cancelled and the thread waited for at most [`STOP_WAIT`] from then,
    /// past which [`Ran::Abandoned`].
    pub fn finish(
        mut self,
        mut cancel_attempt: impl FnMut() -> bool,
        mut end_run: impl FnMut() -> bool,
    ) -> Ran<T> {
        loop {
            if let Some(ran) = self.wait_until(None, &mut cancel_attempt, &mut end_run) {
                return ran;
            }
        }
    }

    /// [`finish`](Self::finish) until `until` at most: `None` once it
    /// passes with no outcome, the job still running, and called again
    /// to go on. Once `cancel_attempt` or `end_run` turned true, it waits
    /// past `until` as `finish` does: the attempt's quit to the thread's
    /// end, the run's end to [`STOP_WAIT`] from it.
    pub fn wait_until(
        &mut self,
        until: Option<Instant>,
        mut cancel_attempt: impl FnMut() -> bool,
        mut end_run: impl FnMut() -> bool,
    ) -> Option<Ran<T>> {
        loop {
            // The stop decision's time: a test's clock under test.
            #[cfg(test)]
            let now = self.tally.now();
            #[cfg(not(test))]
            let now = Instant::now();
            if self.stop_by.is_none() && end_run() {
                self.cancel.cancel();
                self.stop_by = Some(now + STOP_WAIT);
                #[cfg(test)]
                self.tally.settling(now, self.stop_by);
            }
            if self.stop_by.is_none() && !self.attempt_cancelled && cancel_attempt() {
                self.cancel.cancel();
                self.attempt_cancelled = true;
                #[cfg(test)]
                self.tally.settling(now, None);
            }
            #[cfg(test)]
            self.tally.looked(now);
            if self.stop_by.is_some_and(|d| now >= d) {
                #[cfg(test)]
                self.tally.gave_up(now);
                // Detached: the handle and the receiver go, so a late
                // outcome is dropped on its own thread.
                self.handle = None;
                return Some(Ran::Abandoned);
            }
            let signaled = self.attempt_cancelled || self.stop_by.is_some();
            let slice = match until {
                Some(u) if !signaled => {
                    let left = u.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return None;
                    }
                    left.min(SELECT_SLICE)
                }
                _ => SELECT_SLICE,
            };
            match self.outcome {
                None => match self.rx.recv_timeout(slice) {
                    Ok(Ok(done)) => self.outcome = Some(Ran::Done(done)),
                    Ok(Err(why)) => self.outcome = Some(Ran::Refused(why.to_owned())),
                    Err(RecvTimeoutError::Disconnected) => {
                        self.outcome = Some(Ran::Refused(ENDED.to_owned()));
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                },
                Some(_) => match self.poll() {
                    Some(ran) => return Some(ran),
                    None => thread::sleep(slice),
                },
            }
        }
    }
}

/// Starts `body` on a `skin-import` thread; a test can have the start
/// refused.
fn spawn(body: impl FnOnce() + Send + 'static) -> std::io::Result<thread::JoinHandle<()>> {
    #[cfg(test)]
    tests::spawning_hook();
    #[cfg(test)]
    if tests::spawn_refused() {
        return Err(std::io::Error::other("refused by the test"));
    }
    #[cfg(test)]
    tests::worker_starting();
    let spawned = thread::Builder::new()
        .name("skin-import".to_owned())
        .spawn(body);
    #[cfg(test)]
    if spawned.is_err() {
        tests::spawn_failed();
    }
    spawned
}

/// What became of a kind at startup, for its line and the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// Its skin is installed.
    Installed,
    /// Its skin was refused, for the reason.
    Refused(String),
    /// Its skin is pending: it reads this chart fact as it is built, and
    /// is built for each chart before its play.
    Pending(FactId),
}

/// The stdout line of `kind`: `skin: <kind>: installed`, `skin: <kind>:
/// refused: <reason>` or `skin: <kind>: pending: <what it reads>`.
pub fn line(kind: ScreenKind, shown: &Shown) -> String {
    let kind = name(kind);
    match shown {
        Shown::Installed => format!("skin: {kind}: installed"),
        Shown::Pending(fact) => format!(
            "skin: {kind}: pending: reads {} as it is built; built for each chart before its play",
            fact_name(*fact)
        ),
        Shown::Refused(why) => format!("skin: {kind}: refused: {why}"),
    }
}

/// The select screen's notice of a refused kind other than play: one line naming the kind and the reason. Play's refusal is its
/// admission notice instead ([`crate::render_side::SkinState`]).
pub fn notice(kind: ScreenKind, why: &str) -> String {
    Message::SkinBuiltIn {
        screen: screen_label(kind),
        why,
    }
    .text()
}

/// The launch screen's step while `kind`'s skin is imported and
/// installed, the `place`th of the `of` kinds configured (design.md
/// "Rendering and Skins", the launch screen).
pub fn step(kind: ScreenKind, place: usize, of: usize) -> String {
    Message::StartupSkin {
        screen: screen_label(kind),
        place,
        of,
    }
    .text()
}

/// `kind`'s name on the player's screens.
const fn screen_label(kind: ScreenKind) -> Label {
    match kind {
        ScreenKind::Play => Label::ScreenPlay,
        ScreenKind::Selection => Label::ScreenSelection,
        ScreenKind::Decision => Label::ScreenDecision,
        ScreenKind::Result => Label::ScreenResult,
    }
}

/// An installed bundle's atlas array: its level-0 texels
/// ([`SkinBundle::atlas_texels`]) and its pages' side.
#[derive(Clone, Copy, Debug)]
pub struct Atlas {
    pub texels: u64,
    pub side: u32,
}

/// Logs an installed skin of `kind`: one line with its atlas's texels, page
/// side and layers, and the texels every kind's committed skin is charged
/// together against the
/// shared limit, its counters, then its definition files and file
/// choices, the lists last since a record is cut at the log's line cap;
/// then its notes, located, at most the log's cap, and a count of the rest
/// (design.md "Log File"), into `log` (the run's, [`log::logger`]).
pub fn log_installed(
    kind: ScreenKind,
    summary: &Summary,
    atlas: Atlas,
    committed: u64,
    log: &dyn log::Log,
) {
    let Atlas { texels, side } = atlas;
    let square = u64::from(side).saturating_mul(u64::from(side)).max(1);
    let head = format!(
        "installed; atlas {texels} texels (side {side}, {} layers), committed {committed} \
         of {} texels",
        texels / square,
        render::SHARED_TEXELS,
    );
    log_summary(kind, &head, summary, log);
}

/// Logs a pending play skin's specialization for an attempt, as an
/// installed skin's summary ([`log_installed`]) after one line with the
/// facts it read, the job's wall time (from its start to its thread's
/// join: reads, scheduling and waits included) and its atlas.
pub fn log_specialized(
    summary: &Summary,
    facts: &FactDeps,
    job: Duration,
    atlas: Atlas,
    log: &dyn log::Log,
) {
    let Atlas { texels, side } = atlas;
    let square = u64::from(side).saturating_mul(u64::from(side)).max(1);
    let read = if facts.reads.is_empty() {
        "none".to_owned()
    } else {
        facts
            .reads
            .iter()
            .map(|r| format!("{:?}={:?}", r.fact, r.value))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let head = format!(
        "specialized; facts {read}; job {} ms; atlas {texels} texels (side {side}, {} layers)",
        job.as_millis(),
        texels / square,
    );
    log_summary(ScreenKind::Play, &head, summary, log);
}

/// `head`, then `summary`'s counters, definition files and file choices
/// on the same line, then its notes, located, as `kind`'s log summary.
fn log_summary(kind: ScreenKind, head: &str, summary: &Summary, log: &dyn log::Log) {
    let u = &summary.usage;
    let mut head = format!(
        "{head}; elements {} images {} frames {} files {} fonts {} texts {} notes {}; \
         files {}; choices ",
        u.elements,
        u.images,
        u.frames,
        u.files,
        u.fonts,
        u.texts,
        u.notes,
        summary.sources.join(", ")
    );
    if summary.files.is_empty() {
        head.push_str("none");
    }
    for (i, f) in summary.files.iter().enumerate() {
        if i > 0 {
            head.push_str(", ");
        }
        let candidate = f.candidate.as_deref().unwrap_or("none");
        let _ = write!(head, "{} = {candidate} ({:?})", f.choice, f.rule);
    }
    // The chart layer given up first, so the log's cap on notes never
    // hides it.
    let notes = summary
        .chart_layer
        .iter()
        .map(|why| {
            format!(
                "config: Warning: the chart layer does not fit ({why}); the chart's own images are absent"
            )
        })
        .chain(summary.notes.iter().map(|n| {
            let at =
                n.at.map_or_else(|| "config".to_owned(), |at| summary.locate(at));
            format!("{at}: {:?}: {}", n.severity, n.kind)
        }))
        .collect::<Vec<_>>();
    log_file::summary_to(
        &format!("skin: {}", name(kind)),
        &head,
        notes.into_iter(),
        summary.suppressed,
        log,
    );
}

/// The jobs [`run_job`] has started in the process (dev-tools).
#[cfg(feature = "dev-tools")]
static JOBS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The job threads [`run_job`] has joined in the process (dev-tools).
#[cfg(feature = "dev-tools")]
static JOINED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The jobs [`run_job`] has started in the process (dev-tools).
#[cfg(feature = "dev-tools")]
pub fn jobs_started() -> u64 {
    JOBS.load(std::sync::atomic::Ordering::SeqCst)
}

/// The job threads [`run_job`] has joined in the process (dev-tools):
/// each ended thread whose outcome it returned, a panic's and a silent
/// end's included; never an abandoned one.
#[cfg(feature = "dev-tools")]
pub fn jobs_joined() -> u64 {
    JOINED.load(std::sync::atomic::Ordering::SeqCst)
}

/// A launch path, by the screen kinds its startup imports, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch {
    /// Song selection: play, selection, decision, result.
    Selection,
    /// `tapestry play <chart>`: play, then result; a play skin that cannot
    /// be used fails the run.
    Direct,
}

impl Launch {
    const fn kinds(self) -> &'static [ScreenKind] {
        match self {
            Self::Selection => &[
                ScreenKind::Play,
                ScreenKind::Selection,
                ScreenKind::Decision,
                ScreenKind::Result,
            ],
            Self::Direct => &[ScreenKind::Play, ScreenKind::Result],
        }
    }
}

/// A kind's build as [`startup`] runs it: [`build`] in production.
pub type Build = Arc<
    dyn Fn(ScreenKind, &SkinChoice, SkinSession, &ImportTarget, &Cancel) -> KindOutcome
        + Send
        + Sync,
>;

/// What startup leaves for the first screen.
#[derive(Debug, Default)]
pub struct Started {
    /// Play's admission notice when its skin was refused (song selection):
    /// no chart is admitted, and the built-in skin does not stand in.
    pub play: Option<String>,
    /// The select screen's one notice line for the other kinds refused.
    pub notice: Option<String>,
    /// Play's pending skin, marked pending on the render thread: each
    /// attempt is prepared with its specialization ([`PendingSkin`]).
    pub pending: Option<PendingSkin>,
    /// The installed selection skin's song list: its center slot and its
    /// placements, which the select screen's view is made for.
    pub selection: Option<(usize, usize)>,
    /// The result kind's skin: a fixed one installed at startup, or one
    /// laid out per attempt and view, its prepared atlas uploaded after
    /// each attempt's commit (the S10-09i design's D2).
    pub result: Option<crate::result_skin::ResultStart>,
    /// The page side of the committed play skin's chart layer, when it
    /// keeps one: the chart's images are fitted for it (S10-12).
    pub play_chart: Option<u32>,
    /// Whether the installed selection skin draws the chart's images: the
    /// cursor's are then read into its chart-image pool (design.md
    /// "Rendering and Skins", chart images).
    pub selection_chart: bool,
    /// The kinds installed for every chart and the session they were
    /// imported with: what a choice re-imports for another BGA setting
    /// ([`crate::reimport`]).
    pub installed: Installed,
}

impl PartialEq for Started {
    /// The notices and the selection windows equal, and the pending
    /// skins the same one, if any.
    fn eq(&self, other: &Self) -> bool {
        self.play == other.play
            && self.notice == other.notice
            && self.selection == other.selection
            && self.play_chart == other.play_chart
            && self.selection_chart == other.selection_chart
            && match (&self.pending, &other.pending) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(&a.play, &b.play),
                _ => false,
            }
    }
}

impl Eq for Started {}

/// Why startup ended the run.
#[derive(Debug)]
pub enum StartupEnd {
    /// The window closed: the run ends as at any close.
    Closed,
    /// The run fails with this error.
    Failed(anyhow::Error),
}

/// Imports and selects the skin configured for each kind of `launch`, in
/// order, one kind at a time: each job is joined, and each selection
/// answered, before the next kind's job starts, so at most one candidate
/// exists beside the committed installations. An unconfigured kind sends
/// nothing. Before each configured kind's job, the launch screen is told
/// the step ([`step`]); none follows a close. Each kind's outcome is one
/// `skin:` line on stdout and in the log, and an installed skin's summary
/// is logged ([`log_installed`]).
///
/// - A play skin that cannot be used refuses every chart on the song
///   selection path ([`Started::play`]); on the direct path it fails the
///   run, whatever refused it, before the result kind's build starts.
/// - Another kind refused keeps its built-in screen, with one notice line
///   ([`Started::notice`]).
/// - A healthy refusal of an installation moves on to the next kind.
///
/// # Errors
///
/// [`StartupEnd::Closed`] once `stop` (the window's close) is seen: no
/// further build, selection or screen follows; a job past [`STOP_WAIT`]
/// is abandoned. [`StartupEnd::Failed`] for the direct path's play
/// refusal, a selection unanswered past its bound (no later kind's build
/// starts), and the render thread's end or failure.
pub fn startup(
    render: &RenderLink,
    skins: &SkinChoices,
    launch: Launch,
    session: SkinSession,
    build: &Build,
    mut stop: impl FnMut() -> bool,
) -> Result<Started, StartupEnd> {
    let mut started = Started {
        installed: Installed::new(session, Arc::clone(build)),
        ..Started::default()
    };
    let mut notices = Vec::new();
    let mut committed = 0_u64;
    let configured = launch
        .kinds()
        .iter()
        .filter(|&&kind| choice_of(skins, kind).is_some())
        .count();
    let mut place = 0;
    for &kind in launch.kinds() {
        let Some(choice) = choice_of(skins, kind) else {
            continue;
        };
        if stop() {
            return Err(StartupEnd::Closed);
        }
        place += 1;
        render.launch_step(&step(kind, place, configured));
        let Some((limits, size)) = render.atlas_limits() else {
            return Err(StartupEnd::Failed(anyhow::anyhow!(
                "the screen packs no skin"
            )));
        };
        let target = ImportTarget {
            limits,
            size,
            default_font: DefaultFont::runtime,
        };
        started.installed.target = Some(target);
        let job = {
            let build = Arc::clone(build);
            let choice = choice.clone();
            move |cancel: &Cancel| build(kind, &choice, session, &target, cancel)
        };
        let ran = run_cancellable(job, &mut stop);
        let shown = match ran {
            // A job stopped by the close, cancelled or abandoned.
            _ if stop() => return Err(StartupEnd::Closed),
            Ran::Abandoned => return Err(StartupEnd::Closed),
            Ran::Refused(why) | Ran::Done(KindOutcome::Refused(why)) => Shown::Refused(why),
            // Only play's skin can be pending ([`built`]).
            Ran::Done(KindOutcome::Pending(play, note)) => {
                match answered(kind, render.pend(kind), &mut stop)? {
                    None => {
                        started.pending = Some(PendingSkin::new(play));
                        Shown::Pending(note.fact)
                    }
                    Some(why) => Shown::Refused(why),
                }
            }
            Ran::Done(KindOutcome::ResultPending(result, note)) => {
                started.result = Some(crate::result_skin::ResultStart::Pending(result));
                Shown::Pending(note.fact)
            }
            // A result skin with no fact pending: installed as the result
            // kind's, for every chart (the S10-09i design's D2). Refused, it
            // is tried again after each attempt's commit.
            // Its runtime is the run's, whatever its installation does
            // (s7-07-design §3.7.1 M2): offered here, retained.
            Ran::Done(KindOutcome::Bundle(bundle, summary, script))
                if kind == ScreenKind::Result =>
            {
                let script = render.scripts().offer_result(script, true);
                started.result = Some(crate::result_skin::ResultStart::Fixed(
                    Arc::clone(&bundle),
                    script,
                ));
                started.installed.result = Some(choice.clone());
                let (texels, side) = (bundle.atlas_texels(), bundle.side());
                match answered(kind, render.select(kind, Some(bundle)), &mut stop)? {
                    None => {
                        committed = committed.saturating_add(texels);
                        let atlas = Atlas { texels, side };
                        log_installed(kind, &summary, atlas, committed, log::logger());
                        Shown::Installed
                    }
                    Some(why) => Shown::Refused(why),
                }
            }
            Ran::Done(KindOutcome::Bundle(bundle, summary, script)) => {
                let (texels, side) = (bundle.atlas_texels(), bundle.side());
                let skin = bundle.skin();
                let window = (kind == ScreenKind::Selection)
                    .then(|| (skin.song_list_center(), skin.song_list_slots()));
                let chart = (kind == ScreenKind::Play)
                    .then(|| bundle.chart_layer().map(|_| side))
                    .flatten();
                // The selection's pool: its firm layer is charged with the
                // installation, one layer of the page side raised to the
                // text layer's least.
                let pooled = kind == ScreenKind::Selection
                    && bundle.chart_layer().is_none()
                    && bundle.skin().has_chart_images();
                let pool_side = u64::from(side.max(skin_model::MIN_TEXT_SIDE));
                let firm = if pooled { pool_side * pool_side } else { 0 };
                let base = (kind == ScreenKind::Play).then(|| Specialization {
                    bundle: Arc::clone(&bundle),
                    summary: summary.clone(),
                    facts: FactDeps {
                        scene: ScreenKind::Play,
                        reads: Vec::new(),
                    },
                    session,
                    kept: None,
                });
                let pending = render.select_with(kind, Some(bundle), script);
                match answered(kind, pending, &mut stop)? {
                    None => {
                        if window.is_some() {
                            started.selection = window;
                        }
                        if let Some(base) = base {
                            started.play_chart = chart;
                            started.installed.play = Some(Arc::new(PendingPlay::installed(
                                choice.clone(),
                                Arc::clone(build),
                                base,
                                target,
                            )));
                        }
                        if kind == ScreenKind::Decision {
                            started.installed.decision = Some(choice.clone());
                        }
                        if kind == ScreenKind::Selection {
                            started.selection_chart = pooled;
                        }
                        committed = committed.saturating_add(texels).saturating_add(firm);
                        let atlas = Atlas { texels, side };
                        log_installed(kind, &summary, atlas, committed, log::logger());
                        Shown::Installed
                    }
                    Some(why) => Shown::Refused(why),
                }
            }
        };
        report(kind, &shown);
        match shown {
            Shown::Installed | Shown::Pending(_) => {}
            Shown::Refused(why) if kind == ScreenKind::Play => {
                if launch == Launch::Direct {
                    return Err(StartupEnd::Failed(anyhow::anyhow!(
                        "the play skin cannot be used: {why}"
                    )));
                }
                started.play = Some(Message::SkinUnusable { why: &why }.text());
            }
            Shown::Refused(why) => {
                // No installation reached the render thread: the choice's
                // built-in presentation is the refusal's (dev-tools).
                #[cfg(feature = "dev-tools")]
                if kind == ScreenKind::Decision {
                    render.note_decision_refused();
                }
                notices.push(notice(kind, &why));
            }
        }
    }
    if !notices.is_empty() {
        started.notice = Some(notices.join(" / "));
    }
    Ok(started)
}

/// The startup probe of the pending result skin `pending`, imported once
/// on the selection path after the installations (design.md "beatoraja
/// Lua Skins", the result skin's preload; "State Model", Startup) on a
/// `skin-import` thread, as every import runs ([`run_cancellable`]). When
/// `kept` (the kept probe's rule, [`crate::result_skin::kept_probe_fits`])
/// and a result runtime permit is free, it is imported kept, else plain
/// ([`crate::result_skin::PendingResult::import_probe`]).
///
/// # Errors
///
/// [`StartupEnd::Closed`] once `stop` (the window's close) is seen: the
/// import is cancelled and waited for at most [`STOP_WAIT`].
pub fn result_probe(
    pending: &Arc<crate::result_skin::PendingResult>,
    scripts: &crate::screens::Scripts,
    kept: bool,
    mut stop: impl FnMut() -> bool,
) -> Result<crate::result_skin::ProbeOutcome, StartupEnd> {
    use crate::result_skin::ProbeOutcome;
    let permit = if kept {
        scripts.result_permit(&[])
    } else {
        None
    };
    #[cfg(feature = "dev-tools")]
    let began = Instant::now();
    let pending = Arc::clone(pending);
    let ran = run_cancellable(
        move |cancel: &Cancel| pending.import_probe(permit, cancel),
        &mut stop,
    );
    let outcome = match ran {
        _ if stop() => return Err(StartupEnd::Closed),
        Ran::Abandoned => return Err(StartupEnd::Closed),
        Ran::Refused(why) => ProbeOutcome::Refused(why),
        Ran::Done(outcome) => outcome,
    };
    #[cfg(feature = "dev-tools")]
    {
        let us = crate::dev::loop_probe::us(began.elapsed());
        crate::dev::loop_probe::mark("pre:import", us);
        if crate::dev::loop_probe::on() {
            let what = match &outcome {
                ProbeOutcome::Probe(p) if p.kept() => "kept".to_owned(),
                ProbeOutcome::Probe(_) => "plain".to_owned(),
                ProbeOutcome::Stopped(fact) => format!("stopped {fact:?}"),
                ProbeOutcome::Refused(_) => "refused".to_owned(),
                ProbeOutcome::Bundle => "bundle".to_owned(),
            };
            println!("dev: pre:import {us} us {what}");
        }
    }
    Ok(outcome)
}

/// Prints and logs `kind`'s outcome line ([`line`]).
fn report(kind: ScreenKind, shown: &Shown) {
    let l = line(kind, shown);
    println!("{l}");
    log::info!("{l}");
}

/// `kind`'s configured choice.
const fn choice_of(skins: &SkinChoices, kind: ScreenKind) -> Option<&SkinChoice> {
    match kind {
        ScreenKind::Play => skins.play.as_ref(),
        ScreenKind::Selection => skins.selection.as_ref(),
        ScreenKind::Decision => skins.decision.as_ref(),
        ScreenKind::Result => skins.result.as_ref(),
    }
}

/// [`polled`], with a failure reported as `kind`'s refused line once the
/// selection is withdrawn: `None` committed, or the healthy refusal's
/// reason.
///
/// # Errors
///
/// As [`polled`].
fn answered(
    kind: ScreenKind,
    pending: crate::render_side::PendingSelect,
    stop: &mut impl FnMut() -> bool,
) -> Result<Option<String>, StartupEnd> {
    let answer = polled(kind, pending, stop);
    if let Err(StartupEnd::Failed(e)) = &answer {
        report(kind, &Shown::Refused(format!("{e:#}")));
    }
    answer
}

/// Polls `kind`'s selection `pending` (an installation or the pending
/// marker) to its end: `None` committed, or the healthy refusal's reason.
fn polled(
    kind: ScreenKind,
    mut pending: crate::render_side::PendingSelect,
    stop: &mut impl FnMut() -> bool,
) -> Result<Option<String>, StartupEnd> {
    loop {
        if stop() {
            // Withdrawn as it drops: a completion after it installs
            // nothing.
            drop(pending);
            return Err(StartupEnd::Closed);
        }
        match pending.poll(SELECT_SLICE) {
            None => {}
            Some(Ok(Preparation::Ready)) => return Ok(None),
            Some(Ok(Preparation::Refused(why))) => return Ok(Some(why.to_string())),
            Some(Ok(Preparation::Cancelled | Preparation::Missed)) => {
                return Err(StartupEnd::Failed(anyhow::anyhow!(
                    "the {} skin's installation was cancelled",
                    name(kind)
                )));
            }
            Some(Err(e)) => {
                let what = format!("the {} skin cannot be installed", name(kind));
                return Err(StartupEnd::Failed(anyhow::Error::new(e).context(what)));
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
