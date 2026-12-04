//! A `[bga]` changed on the select screen reaches the next attempt's skins
//! on the player's rig (design.md "beatoraja Lua Skins", installation and
//! specialization): the choice re-imports the installed play skin and the
//! fixed result skin for the live setting, and the attempt's preparation
//! stages the re-imported play skin and takes the result's re-import
//! before its image stage, waiting for its job. Builds are the recording
//! double of [`crate::reimport::tests`].

use std::collections::BTreeSet;
use std::sync::Arc;

use game::{BgaMode, Preparation};
use skin_model::ScreenKind;

use super::*;
use crate::reimport::tests::{Calls, installed_play, making, recording, session, target};
use crate::reimport::{Installed, Reimport};

/// The rig's session in `mode`.
fn bga(mode: BgaMode) -> game::BgaSession {
    game::BgaSession {
        settings: game::BgaSettings {
            mode,
            ..game::BgaSettings::default()
        },
        autoplay: false,
    }
}

/// A choice made with `[bga]` off, the play and fixed result skins
/// installed with it on: the attempt stages a play skin built for off,
/// not the installation, and the result skin is the one re-imported for
/// off; each kind was built once, for off.
#[test]
fn a_choice_in_another_setting_prepares_the_attempt_with_reimported_skins() {
    let _serial = imports::serial();
    let l = loaded("", "tapestry");
    let screens = Installers::default();
    on_rig(l.chart(), &screens, false, |rig| {
        let calls = Calls::default();
        let base = screens.play().expect("the installed play skin");
        let old = bundle();
        let on = session(BgaMode::On);
        let off = session(BgaMode::Off);
        rig.reimport = Reimport::new(Installed {
            play: Some(installed_play(&base, recording(&calls, None))),
            decision: None,
            result: Some(crate::imports::tests::choice("/work/result", "r.json")),
            session: on,
            target: Some(target()),
            build: Some(recording(&calls, None)),
        });
        rig.result_skin = ResultSkin::new(Some(ResultStart::Fixed(Arc::clone(&old), None)))
            .with_scripts(rig.render.scripts().clone())
            .with_session(on);
        rig.bga_session = bga(BgaMode::Off);
        rig.reimport_at_choice();
        assert!(rig.pending.is_some(), "built for each attempt from here");
        let mut h = begin(rig, &l);
        assert_eq!(polled(rig, &mut h).unwrap(), Preparation::Ready);
        let staged = screens.staging().expect("the attempt's staging");
        assert!(!Arc::ptr_eq(&staged, &base), "not the installation");
        assert_eq!(rig.result_skin.fixed_session(), Some(off));
        assert!(
            !matches!(rig.result_skin.upload(), Some(crate::result_skin::Upload::Bundle(b)) if Arc::ptr_eq(&b, &old)),
            "the result's re-import uploads"
        );
        let built: BTreeSet<_> = calls
            .lock()
            .unwrap()
            .iter()
            .map(|(k, s)| format!("{k:?} {:?}", s.bga))
            .collect();
        assert_eq!(
            built,
            [ScreenKind::Play, ScreenKind::Result]
                .iter()
                .map(|k| format!("{k:?} {:?}", BgaMode::Off))
                .collect()
        );
        assert_eq!(calls.lock().unwrap().len(), 2, "each once");
        assert!(!rig.reimport.running());
    });
}

/// The render thread refuses to stage a play skin's re-import: the
/// attempt is staged with the skin staged last instead (the installation
/// first, then a re-import the render thread staged), with the select
/// screen's notice each time; the attempt is never refused for it.
#[test]
fn a_refused_staging_of_a_play_reimport_stages_the_skin_staged_last() {
    let _serial = imports::serial();
    let l = loaded("", "tapestry");
    let screens = Installers::default();
    on_rig(l.chart(), &screens, false, |rig| {
        let calls = Calls::default();
        let base = screens.play().expect("the installed play skin");
        let [refused, staged_last, third] = [bundle(), bundle(), bundle()];
        let build = making(
            &calls,
            vec![
                Arc::clone(&refused),
                Arc::clone(&staged_last),
                Arc::clone(&third),
            ],
        );
        rig.reimport = Reimport::new(Installed {
            play: Some(installed_play(&base, build)),
            decision: None,
            result: None,
            session: session(BgaMode::On),
            target: Some(target()),
            build: None,
        });
        let attempt = |rig: &mut PlayerRig<'_>, mode: BgaMode| {
            rig.bga_session = bga(mode);
            rig.reimport_at_choice();
            let mut h = begin(rig, &l);
            assert_eq!(polled(rig, &mut h).unwrap(), Preparation::Ready);
            let notices = std::mem::take(&mut *rig.system_notices.lock().unwrap());
            (screens.staging().expect("the attempt's staging"), notices)
        };
        // Its re-import refused at the staging: the installation.
        *screens.refuse_staging.lock().unwrap() = Some(Arc::clone(&refused));
        let (staged, notices) = attempt(rig, BgaMode::Off);
        assert!(Arc::ptr_eq(&staged, &base), "the installation");
        assert!(
            notices.iter().any(|n| n.contains("staging refused (test)")),
            "{notices:?}"
        );
        // A re-import staged.
        let (staged, notices) = attempt(rig, BgaMode::Autoplay);
        assert!(Arc::ptr_eq(&staged, &staged_last));
        assert!(notices.is_empty(), "{notices:?}");
        // A later one refused at the staging: the one staged last.
        *screens.refuse_staging.lock().unwrap() = Some(Arc::clone(&third));
        let (staged, notices) = attempt(rig, BgaMode::Off);
        assert!(Arc::ptr_eq(&staged, &staged_last), "the skin staged last");
        assert!(
            notices.iter().any(|n| n.contains("staging refused (test)")),
            "{notices:?}"
        );
        assert_eq!(calls.lock().unwrap().len(), 3, "{calls:?}");
    });
}

/// An autoplay attempt whose play skin's re-import the render thread
/// refuses to stage is staged again with the skin kept, with autoplay's
/// scratch notes: the turntable's timeline is the attempt's both times.
#[test]
fn a_restaged_autoplay_attempt_keeps_its_scratch_notes() {
    let _serial = imports::serial();
    let (_dir, l) = crate::imports::facts::tests::loaded_session(
        "#BPM 120\n#00116:0101\n#00211:01\n",
        "tapestry",
        true,
    );
    let screens = Installers::default();
    on_rig(l.chart(), &screens, false, |rig| {
        let calls = Calls::default();
        let base = screens.play().expect("the installed play skin");
        let refused = bundle();
        rig.reimport = Reimport::new(Installed {
            play: Some(installed_play(
                &base,
                making(&calls, vec![Arc::clone(&refused)]),
            )),
            decision: None,
            result: None,
            session: session(BgaMode::On),
            target: Some(target()),
            build: None,
        });
        rig.autoplay = true;
        rig.bga_session = bga(BgaMode::Off);
        rig.reimport_at_choice();
        *screens.refuse_staging.lock().unwrap() = Some(Arc::clone(&refused));
        let mut h = begin(rig, &l);
        assert_eq!(polled(rig, &mut h).unwrap(), Preparation::Ready);
        let staged = screens.staging().expect("the attempt's staging");
        assert!(Arc::ptr_eq(&staged, &base), "the skin kept");
        let scratch = rig.render.attempt_scratch();
        assert_eq!(scratch.len(), 2, "staged twice: {scratch:?}");
        assert!(scratch[0] > 0, "{scratch:?}");
        assert_eq!(scratch[0], scratch[1], "the same timeline");
    });
}
