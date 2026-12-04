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
use crate::reimport::tests::{Calls, installed_play, recording, session, target};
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
