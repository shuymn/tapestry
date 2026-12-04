//! The installed kinds follow the live `[bga]` from the choice that finds
//! it changed (design.md "beatoraja Lua Skins", installation and
//! specialization): one job per choice re-imports the decision and fixed
//! result skins for the setting, the play skin becomes one built for each
//! attempt, and a refused re-import keeps the skin installed before, with
//! a notice. Builds are a recording double, so what each kind was built
//! for is observed directly; the render thread is the test installers'.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use game::BgaMode;
use render::SkinBundle;
use skin_beatoraja::{FactDeps, Usage};
use skin_model::ScreenKind;

use super::{Installed, PlayAtChoice, Reimport};
use crate::imports::{
    Build, ForAttempt, KindOutcome, PendingPlay, PendingSkin, SkinSession, Specialization,
    Specialized, Summary,
};
use crate::render_side::tests::{Installers, bundle};
use crate::result_skin::{ResultSkin, ResultStart, Upload};
use crate::screens::ScriptSlot;

/// Each build asked of the double: its kind and session.
pub(crate) type Calls = Arc<Mutex<Vec<(ScreenKind, SkinSession)>>>;

/// How long a wait for what must come may take before the test fails.
const WATCHDOG: Duration = Duration::from_secs(600);

pub(crate) fn session(bga: BgaMode) -> SkinSession {
    SkinSession {
        bga,
        ..SkinSession::default()
    }
}

pub(crate) fn summary() -> Summary {
    Summary {
        sources: Vec::new(),
        files: Vec::new(),
        usage: Usage::default(),
        notes: Vec::new(),
        suppressed: 0,
        chart_layer: None,
    }
}

/// A build that records each call and makes a new bundle, or refuses with
/// `refuse`.
pub(crate) fn recording(calls: &Calls, refuse: Option<&'static str>) -> Build {
    let calls = Arc::clone(calls);
    Arc::new(move |kind, _choice, session, _target, _cancel| {
        calls.lock().unwrap().push((kind, session));
        match refuse {
            Some(why) => KindOutcome::Refused(why.to_owned()),
            None => KindOutcome::Bundle(bundle(), summary(), ScriptSlot::default()),
        }
    })
}

pub(crate) fn target() -> crate::imports::ImportTarget {
    let r = crate::render_common::offscreen(64, 64);
    crate::imports::tests::target(&r)
}

/// Decision and a fixed result installed in `on`, built by `build`.
fn installed(build: Build) -> Installed {
    Installed {
        play: None,
        decision: Some(crate::imports::tests::choice("/work/decision", "d.json")),
        result: Some(crate::imports::tests::choice("/work/result", "r.json")),
        session: session(BgaMode::On),
        target: Some(target()),
        build: Some(build),
    }
}

/// The play skin `base` installed in `on`, re-imported by `build`.
pub(crate) fn installed_play(base: &Arc<SkinBundle>, build: Build) -> Arc<PendingPlay> {
    let spec = Specialization {
        bundle: Arc::clone(base),
        summary: summary(),
        facts: FactDeps {
            scene: ScreenKind::Play,
            reads: Vec::new(),
        },
        session: session(BgaMode::On),
        kept: None,
    };
    Arc::new(PendingPlay::installed(
        crate::imports::tests::choice("/work/play", "p.json"),
        build,
        spec,
        target(),
    ))
}

/// Waits for `r`'s job to end.
fn landed(r: &mut Reimport) {
    let began = Instant::now();
    while !r.wait(
        Instant::now() + Duration::from_millis(10),
        || false,
        || false,
    ) {
        assert!(began.elapsed() < WATCHDOG, "the re-import never ended");
    }
}

/// The decision skin's re-import installed for `live`, looked at until its
/// selection answered: the notice of a refusal.
fn installed_decision(
    r: &mut Reimport,
    link: &crate::render_side::RenderLink,
    live: SkinSession,
) -> Option<String> {
    let began = Instant::now();
    loop {
        let notice = r.install_decision(link, live);
        if notice.is_some() || r.select.is_none() {
            return notice;
        }
        assert!(began.elapsed() < WATCHDOG, "the selection never answered");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A choice in the setting the kinds were installed with begins nothing;
/// one in another begins one job that builds the decision and result
/// skins for it, one after the other; a later choice in that setting asks
/// nothing more of the decision while its re-import is on its way. The
/// result's re-import is taken for its setting only, and the decision's
/// is installed at the next look of the select screen.
#[test]
fn a_choice_in_another_setting_reimports_decision_and_result_for_it() {
    let _serial = crate::imports::tests::serial();
    let calls = Calls::default();
    let screens = Installers::default();
    let link = screens.spawn_bare();
    let on = session(BgaMode::On);
    let off = session(BgaMode::Off);
    let mut r = Reimport::new(installed(recording(&calls, None)));
    assert!(matches!(
        r.at_choice(&link, on, Some(on), || false),
        PlayAtChoice::Kept
    ));
    assert!(!r.running(), "nothing begun in the installed setting");
    assert!(matches!(
        r.at_choice(&link, off, Some(on), || false),
        PlayAtChoice::Kept
    ));
    assert!(r.running());
    landed(&mut r);
    assert_eq!(
        *calls.lock().unwrap(),
        [(ScreenKind::Decision, off), (ScreenKind::Result, off)]
    );
    // The result's re-import is not another setting's.
    let mut other = Reimport::new(installed(recording(&calls, None)));
    other.at_choice(&link, off, Some(on), || false);
    landed(&mut other);
    assert!(other.take_result(on).is_none());
    // Its own setting's, taken once.
    assert!(matches!(r.take_result(off), Some(KindOutcome::Bundle(..))));
    assert!(r.take_result(off).is_none());
    // The decision's, on its way: a choice asks only for the result, whose
    // skin is still the one installed before.
    calls.lock().unwrap().clear();
    r.at_choice(&link, off, Some(off), || false);
    assert!(!r.running(), "the decision is not asked for again");
    assert_eq!(installed_decision(&mut r, &link, off), None);
    assert_eq!(r.wanted(off, None), (false, false), "installed for off");
    assert_eq!(r.wanted(on, None), (true, false), "back to on asks again");
    assert!(calls.lock().unwrap().is_empty());
}

/// A build that records each call and makes a new bundle once `release`
/// is set, held until then; cancelled meanwhile, it stops.
pub(crate) fn held(calls: &Calls, release: &Arc<std::sync::atomic::AtomicBool>) -> Build {
    let calls = Arc::clone(calls);
    let release = Arc::clone(release);
    Arc::new(move |kind, _choice, session, _target, cancel| {
        calls.lock().unwrap().push((kind, session));
        while !release.load(std::sync::atomic::Ordering::Acquire) {
            if cancel.is_cancelled() {
                return KindOutcome::Refused(crate::imports::STOPPED.to_owned());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        KindOutcome::Bundle(bundle(), summary(), ScriptSlot::default())
    })
}

/// A choice left before its play while its re-import runs (cancelled or
/// refused, then Back), the setting changed, and another choice: the old
/// job ends with nothing kept, and the new choice's job builds for the new
/// setting, whose result skin its attempt takes.
#[test]
fn a_choice_after_one_left_reimports_for_its_own_setting() {
    let _serial = crate::imports::tests::serial();
    let calls = Calls::default();
    let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let screens = Installers::default();
    let link = screens.spawn_bare();
    let on = session(BgaMode::On);
    let off = session(BgaMode::Off);
    let autoplay = session(BgaMode::Autoplay);
    let mut r = Reimport::new(installed(held(&calls, &release)));
    r.at_choice(&link, off, Some(on), || false);
    let began = Instant::now();
    while calls.lock().unwrap().is_empty() {
        assert!(began.elapsed() < WATCHDOG, "the job never began");
        std::thread::sleep(Duration::from_millis(1));
    }
    // Left for selection: cancelled, not waited for.
    r.cancel();
    assert!(r.running());
    r.at_choice(&link, autoplay, Some(on), || false);
    release.store(true, std::sync::atomic::Ordering::Release);
    landed(&mut r);
    assert!(matches!(
        r.take_result(autoplay),
        Some(KindOutcome::Bundle(..))
    ));
    assert_eq!(
        installed_decision(&mut r, &link, autoplay),
        None,
        "no notice"
    );
    assert_eq!(r.wanted(autoplay, None), (false, false), "installed for it");
    let calls = calls.lock().unwrap();
    assert_eq!(calls.first(), Some(&(ScreenKind::Decision, off)));
    assert_eq!(
        calls[calls.len() - 2..],
        [
            (ScreenKind::Decision, autoplay),
            (ScreenKind::Result, autoplay)
        ]
    );
}

/// A choice left before its play, and another in the same setting: the
/// cancelled job's outcome is dropped, without a notice, and the new
/// choice begins its own.
#[test]
fn a_choice_after_one_left_in_its_setting_begins_its_own_job() {
    let _serial = crate::imports::tests::serial();
    let calls = Calls::default();
    let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let screens = Installers::default();
    let link = screens.spawn_bare();
    let on = session(BgaMode::On);
    let off = session(BgaMode::Off);
    let mut r = Reimport::new(installed(held(&calls, &release)));
    r.at_choice(&link, off, Some(on), || false);
    r.cancel();
    r.at_choice(&link, off, Some(on), || false);
    release.store(true, std::sync::atomic::Ordering::Release);
    landed(&mut r);
    assert!(matches!(r.take_result(off), Some(KindOutcome::Bundle(..))));
    assert_eq!(installed_decision(&mut r, &link, off), None, "no notice");
}

/// A refused re-import keeps the skin installed before: the decision's
/// notice names the reason and its setting stays, so a later choice asks
/// again; an installation the render thread refuses does the same.
#[test]
fn a_refused_decision_reimport_keeps_the_skin_with_a_notice() {
    let _serial = crate::imports::tests::serial();
    let calls = Calls::default();
    let screens = Installers::default();
    let link = screens.spawn_bare();
    let off = session(BgaMode::Off);
    let mut r = Reimport::new(installed(recording(&calls, Some("broken part"))));
    r.at_choice(&link, off, None, || false);
    landed(&mut r);
    let notice = installed_decision(&mut r, &link, off).expect("a notice");
    assert!(notice.contains("broken part"), "{notice}");
    assert_eq!(r.wanted(off, None), (true, false), "still the old setting");
    // Built, but refused by the render thread.
    let mut r = Reimport::new(installed(recording(&calls, None)));
    r.at_choice(&link, off, None, || false);
    landed(&mut r);
    screens
        .refuse_install
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let notice = installed_decision(&mut r, &link, off);
    screens
        .refuse_install
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(notice.is_some(), "the render thread's refusal is noticed");
    assert_eq!(r.wanted(off, None), (true, false));
}

/// An installed play skin becomes one built for each attempt at the
/// choice that finds the setting changed, play's pending marker asked of
/// the render thread: an attempt in the new setting is re-imported once,
/// then reused; one in the installed setting takes the installation
/// itself, with no job.
#[test]
fn an_installed_play_skin_is_built_for_the_live_setting() {
    let _serial = crate::imports::tests::serial();
    let calls = Calls::default();
    let screens = Installers::default();
    let chart = Arc::new(bms_model::ChartBuilder::new(120_000).build().unwrap());
    let link = screens.spawn(&chart, &bundle());
    let on = session(BgaMode::On);
    let off = session(BgaMode::Off);
    let base = bundle();
    let mut i = installed(recording(&calls, None));
    i.decision = None;
    i.result = None;
    i.play = Some(installed_play(&base, recording(&calls, None)));
    let mut r = Reimport::new(i);
    assert!(matches!(
        r.at_choice(&link, on, None, || false),
        PlayAtChoice::Kept
    ));
    let PlayAtChoice::Pending(play) = r.at_choice(&link, off, None, || false) else {
        panic!("the play skin is built for each attempt from here");
    };
    r.settle_pend(|| false);
    assert_eq!(
        crate::render_side::tests::in_use_attempt(&link),
        "the play skin awaits its specialization",
        "the render thread's play skin is pending"
    );
    let loaded = crate::imports::facts::tests::loaded("", "tapestry");
    let facts = || crate::imports::facts::attempt_facts(&loaded, false);
    let mut skin = PendingSkin::new(play);
    let (got, how) = skin.attempt(facts(), off, || {}, || false, || false);
    let ForAttempt::Ready(built) = got else {
        panic!("{got:?}");
    };
    assert!(matches!(how, Specialized::Ran));
    assert!(!Arc::ptr_eq(&built, &base), "re-imported");
    assert_eq!(*calls.lock().unwrap(), [(ScreenKind::Play, off)]);
    let (again, how) = skin.attempt(facts(), off, || {}, || false, || false);
    assert!(
        matches!((&again, how), (ForAttempt::Ready(b), Specialized::Reused) if Arc::ptr_eq(b, &built))
    );
    let (own, how) = skin.attempt(facts(), on, || {}, || false, || false);
    assert!(
        matches!((&own, how), (ForAttempt::Ready(b), Specialized::Reused) if Arc::ptr_eq(b, &base))
    );
    assert_eq!(calls.lock().unwrap().len(), 1, "no job for its own setting");
    assert!(skin.take_notice().is_none());
}

/// A play re-import refused keeps the installation for that setting, with
/// one notice naming why; it is not tried again while the setting holds.
#[test]
fn a_refused_play_reimport_keeps_the_installation() {
    let _serial = crate::imports::tests::serial();
    let calls = Calls::default();
    let base = bundle();
    let off = session(BgaMode::Off);
    let mut skin = PendingSkin::new(installed_play(
        &base,
        recording(&calls, Some("broken part")),
    ));
    let loaded = crate::imports::facts::tests::loaded("", "tapestry");
    let facts = || crate::imports::facts::attempt_facts(&loaded, false);
    let (got, _) = skin.attempt(facts(), off, || {}, || false, || false);
    assert!(
        matches!(&got, ForAttempt::Ready(b) if Arc::ptr_eq(b, &base)),
        "{got:?}"
    );
    let notice = skin.take_notice().expect("a notice");
    assert!(notice.contains("broken part"), "{notice}");
    let (again, how) = skin.attempt(facts(), off, || {}, || false, || false);
    assert!(
        matches!((&again, how), (ForAttempt::Ready(b), Specialized::Reused) if Arc::ptr_eq(b, &base))
    );
    assert!(skin.take_notice().is_none(), "noticed once");
    assert_eq!(calls.lock().unwrap().len(), 1);
}

/// A build that records each call and makes the next of `made`'s bundles,
/// refusing with "broken part" once they are all used.
pub(crate) fn making(calls: &Calls, made: Vec<Arc<SkinBundle>>) -> Build {
    let calls = Arc::clone(calls);
    let made = Mutex::new(std::collections::VecDeque::from(made));
    Arc::new(move |kind, _choice, session, _target, _cancel| {
        calls.lock().unwrap().push((kind, session));
        match made.lock().unwrap().pop_front() {
            Some(b) => KindOutcome::Bundle(b, summary(), ScriptSlot::default()),
            None => KindOutcome::Refused("broken part".to_owned()),
        }
    })
}

/// After a re-import the render thread staged, a refused one keeps that
/// skin, not the installation: the last skin that worked.
#[test]
fn a_refused_play_reimport_keeps_the_skin_staged_last() {
    let _serial = crate::imports::tests::serial();
    let calls = Calls::default();
    let base = bundle();
    let off_skin = bundle();
    let off = session(BgaMode::Off);
    let autoplay = session(BgaMode::Autoplay);
    let mut skin = PendingSkin::new(installed_play(
        &base,
        making(&calls, vec![Arc::clone(&off_skin)]),
    ));
    let loaded = crate::imports::facts::tests::loaded("", "tapestry");
    let facts = || crate::imports::facts::attempt_facts(&loaded, false);
    let (got, _) = skin.attempt(facts(), off, || {}, || false, || false);
    assert!(matches!(&got, ForAttempt::Ready(b) if Arc::ptr_eq(b, &off_skin)));
    skin.staged(&off_skin);
    let (got, _) = skin.attempt(facts(), autoplay, || {}, || false, || false);
    assert!(
        matches!(&got, ForAttempt::Ready(b) if Arc::ptr_eq(b, &off_skin)),
        "the skin staged last, not the installation: {got:?}"
    );
    let notice = skin.take_notice().expect("a notice");
    assert!(notice.contains("broken part"), "{notice}");
    assert_eq!(calls.lock().unwrap().len(), 2);
}

/// A return to the installed setting stages the installation: a later
/// refused re-import keeps it, not the re-import staged before it.
#[test]
fn a_refused_play_reimport_keeps_the_installation_staged_last() {
    let _serial = crate::imports::tests::serial();
    let calls = Calls::default();
    let base = bundle();
    let off_skin = bundle();
    let on = session(BgaMode::On);
    let off = session(BgaMode::Off);
    let autoplay = session(BgaMode::Autoplay);
    let mut skin = PendingSkin::new(installed_play(
        &base,
        making(&calls, vec![Arc::clone(&off_skin)]),
    ));
    let loaded = crate::imports::facts::tests::loaded("", "tapestry");
    let facts = || crate::imports::facts::attempt_facts(&loaded, false);
    let (got, _) = skin.attempt(facts(), off, || {}, || false, || false);
    assert!(matches!(&got, ForAttempt::Ready(b) if Arc::ptr_eq(b, &off_skin)));
    skin.staged(&off_skin);
    let (got, _) = skin.attempt(facts(), on, || {}, || false, || false);
    assert!(matches!(&got, ForAttempt::Ready(b) if Arc::ptr_eq(b, &base)));
    skin.staged(&base);
    let (got, _) = skin.attempt(facts(), autoplay, || {}, || false, || false);
    assert!(
        matches!(&got, ForAttempt::Ready(b) if Arc::ptr_eq(b, &base)),
        "the installation, staged last: {got:?}"
    );
    assert!(
        skin.take_notice()
            .is_some_and(|n| n.contains("broken part"))
    );
}

/// A re-import the render thread refuses to stage gives way to the skin
/// that worked before, kept for its setting as a refused import is: one
/// notice naming why, and no job for that setting again.
#[test]
fn a_refused_staging_of_a_play_reimport_keeps_the_skin_that_worked() {
    let _serial = crate::imports::tests::serial();
    let calls = Calls::default();
    let base = bundle();
    let off_skin = bundle();
    let off = session(BgaMode::Off);
    let mut skin = PendingSkin::new(installed_play(
        &base,
        making(&calls, vec![Arc::clone(&off_skin)]),
    ));
    assert!(!skin.falls_back(&base), "the installation is no re-import");
    let loaded = crate::imports::facts::tests::loaded("", "tapestry");
    let facts = || crate::imports::facts::attempt_facts(&loaded, false);
    let (got, _) = skin.attempt(facts(), off, || {}, || false, || false);
    assert!(matches!(&got, ForAttempt::Ready(b) if Arc::ptr_eq(b, &off_skin)));
    assert!(skin.falls_back(&off_skin));
    let kept = skin
        .staging_refused(&off_skin, "too large")
        .expect("a skin kept");
    assert!(Arc::ptr_eq(&kept, &base));
    let notice = skin.take_notice().expect("a notice");
    assert!(notice.contains("too large"), "{notice}");
    let (again, how) = skin.attempt(facts(), off, || {}, || false, || false);
    assert!(
        matches!((&again, how), (ForAttempt::Ready(b), Specialized::Reused) if Arc::ptr_eq(b, &base))
    );
    assert!(!skin.falls_back(&base));
    assert_eq!(calls.lock().unwrap().len(), 1, "not tried again");
}

/// A fixed result skin's re-import replaces it, the one it replaced kept
/// until the replacement's upload answers: refused, the replaced skin and
/// its setting come back, its upload returned to be asked for instead;
/// installed, the replacement stays. A refused re-import changes nothing
/// and gives a notice.
#[test]
fn a_fixed_result_skin_keeps_what_it_replaced_until_its_upload_answers() {
    let _serial = crate::imports::tests::serial();
    let on = session(BgaMode::On);
    let off = session(BgaMode::Off);
    let old = bundle();
    let mut rs = ResultSkin::new(Some(ResultStart::Fixed(Arc::clone(&old), None))).with_session(on);
    assert_eq!(rs.fixed_session(), Some(on));
    let notice = rs.reimported(KindOutcome::Refused("broken part".to_owned()), off);
    assert!(notice.is_some_and(|n| n.contains("broken part")));
    assert_eq!(rs.fixed_session(), Some(on), "unchanged");
    let new = bundle();
    let bundled = || KindOutcome::Bundle(Arc::clone(&new), summary(), ScriptSlot::default());
    assert_eq!(rs.reimported(bundled(), off), None);
    assert_eq!(rs.fixed_session(), Some(off));
    let Some(Upload::Bundle(kept)) = rs.upload_answered(false) else {
        panic!("the replaced skin's upload");
    };
    assert!(Arc::ptr_eq(&kept, &old));
    assert_eq!(rs.fixed_session(), Some(on), "back to its setting");
    assert!(matches!(rs.upload(), Some(Upload::Bundle(b)) if Arc::ptr_eq(&b, &old)));
    assert_eq!(rs.reimported(bundled(), off), None);
    assert!(rs.upload_answered(true).is_none());
    assert_eq!(rs.fixed_session(), Some(off), "installed, it stays");
    assert!(
        rs.upload_answered(false).is_none(),
        "nothing left to restore"
    );
}

/// A pending result skin's imports read the live setting from the next
/// attempt on, and what was imported and packed for the other is dropped.
#[cfg(feature = "dev-tools")]
#[test]
fn a_pending_result_skin_follows_the_live_setting() {
    use skin_beatoraja::JudgeClass;
    let _serial = crate::imports::tests::serial();
    let d = crate::result_skin::tests::skin(
        "local lv = ms.number(96)",
        "{ { id = \"dot\", src = \"s\", x = 0, y = 0, w = 8, h = 8 } }",
    );
    let p = crate::result_skin::tests::pending(d.path(), crate::result_skin::tests::LIMITS);
    let on = session(BgaMode::On);
    let mut rs = ResultSkin::new(Some(ResultStart::Pending(p))).with_session(on);
    crate::result_skin::tests::staged_at(&mut rs, 12, JudgeClass::Normal);
    assert!(rs.image().is_some(), "the probe's images");
    rs.follow_bga(SkinSession::default());
    assert!(rs.image().is_some(), "the same setting keeps them");
    let off = session(BgaMode::Off);
    rs.follow_bga(off);
    assert!(rs.image().is_none(), "dropped for the other setting");
    assert_eq!(rs.pending_start().map(|p| p.bga()), Some(off.bga()));
    crate::result_skin::tests::staged_at(&mut rs, 12, JudgeClass::Normal);
    assert!(rs.image().is_some(), "prepared again for the new setting");
}
