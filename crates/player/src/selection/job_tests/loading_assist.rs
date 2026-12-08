use std::path::{Path, PathBuf};
use std::sync::Arc;

use bms_model::{AssistOptions, TimeUs};
use game::coord::Spawner;
use game::{AppRig as _, DataRoot, Loaded, Loading, Rig as _};

use super::{bench, outcome, settings, song};
use crate::loading_state::{LifetimeState, LoadInput};
use crate::loading_text::{ChosenChart, LoadingText, Stage};
use crate::render_side::tests::Installers;

fn constant() -> game::AssistSettings {
    game::AssistSettings {
        constant: true,
        ..game::AssistSettings::default()
    }
}

fn legacy_note() -> game::AssistSettings {
    game::AssistSettings {
        legacy_note: true,
        ..game::AssistSettings::default()
    }
}

const LEAD_IN: TimeUs = TimeUs(-2_000_000);

fn tempo_changes_and_a_last_long_note(dir: &Path) -> PathBuf {
    let path = song(dir, "#BPM01 150.5\n#BPM02 200\n#LNTYPE 1\n");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!("{text}#00108:01\n#00211:0101\n#00308:02\n#00311:01\n#00352:01\n#00552:01\n"),
    )
    .unwrap();
    path
}

fn listed(dir: &Path) -> library::ChartEntry {
    let (lib, _) = library::Library::open(&dir.join("library.db")).unwrap();
    lib.scan(&[dir.join("song")], library::ScanOptions::default())
        .unwrap()
        .finish()
        .unwrap();
    lib.charts().unwrap().remove(0)
}

fn adjustment() -> game::adjustment::Adjustment {
    let hispeed = game::HiSpeedSettings {
        reference: game::HiSpeedReference::Main,
        ..game::HiSpeedSettings::default()
    };
    let covers = game::Covers {
        sudden: game::Cover {
            amount: 250,
            on: true,
        },
        ..game::Covers::default()
    };
    game::adjustment::Adjustment::new(
        game::PlayOptions::new(hispeed, covers).unwrap(),
        game::adjustment::ControlRoles::default(),
        LEAD_IN,
        0,
    )
}

#[derive(Debug, PartialEq, Eq)]
struct Shown {
    bpm_current_x100: Option<u32>,
    bpm_range: Option<skin_model::BpmRange>,
    hispeed_x100: Option<u32>,
    duration: Option<skin_model::DurationRatio>,
    variants: [Option<skin_model::DurationRatio>; 8],
    remaining: Option<TimeUs>,
}

fn loading(chart: ChosenChart) -> Shown {
    let text = LoadingText {
        chart,
        ..LoadingText::default()
    };
    let update = LifetimeState::new(1, TimeUs(0), &text, None, Some(adjustment().snapshot()))
        .apply(LoadInput::Stage(Stage::Chart));
    let frame = crate::render_side::loading_frame_of(
        1,
        TimeUs(0),
        Some(&update),
        None,
        0,
        skin_model::AppReadouts::LAUNCH,
    );
    let r = frame.readouts;
    Shown {
        bpm_current_x100: r.bpm_current_x100,
        bpm_range: r.bpm_range,
        hispeed_x100: r.hispeed_x100,
        duration: r.duration,
        variants: r.duration_variants,
        remaining: frame.remaining,
    }
}

fn ready(loaded: &Loaded) -> Shown {
    let attempt = loaded.attempt();
    let tempo = &attempt.tempo;
    let mut adjust = adjustment();
    adjust
        .attach(LEAD_IN, tempo.references().ok(), tempo.speed(), tempo)
        .unwrap();
    let s = adjust.snapshot();
    let head = TimeUs(LEAD_IN.0 + s.display_offset_us);
    let (_, r) = render::presentation::frame(
        &s,
        game::adjustment::TempoMap::bpm_at(tempo, head),
        tempo.references().ok(),
        tempo.speed(),
        true,
    );
    assert!(r.hispeed_x100.is_some(), "{r:?}");
    Shown {
        bpm_current_x100: r.bpm_current_x100,
        bpm_range: crate::attempt_context::bpm_range(tempo.meta()),
        hispeed_x100: r.hispeed_x100,
        duration: r.duration,
        variants: r.duration_variants,
        remaining: Some(attempt.finish),
    }
}

struct Seen {
    listed: library::ChartEntry,
    entered: Shown,
    read: Shown,
    prepared: Shown,
    ready: Shown,
}

fn through_ready(file: game::AssistSettings, recorded: Option<AssistOptions>) -> Seen {
    let dir = tempfile::tempdir().unwrap();
    let path = tempo_changes_and_a_last_long_note(dir.path());
    let listed = listed(dir.path());
    let mut settings = settings();
    settings.player.assist = file;
    let root = || DataRoot::new(dir.path().join("app"));
    let config = || crate::session_config(replay::ReceiveMethod::Scripted, None);
    let parts = || game::Parts::unsaved(&settings.player);
    let playback = recorded.map(|assist| {
        let identity = Loaded::load(root(), settings.clone(), &path, config(), parts())
            .unwrap()
            .chart()
            .identity
            .clone();
        let mut record = crate::selection::tests::slot_record(identity.sha256);
        record.chart.identity = identity.clone();
        record.chart.identity.loader_version = bms_parser::LOADER_VERSION;
        record.status.finalized = TimeUs(60_000_000);
        record.assist = assist;
        Arc::new(game::playback(game::ReplaySlot::ALL[0], record, &identity.sha256).unwrap())
    });
    let mut loaded = match &playback {
        None => Loaded::load(root(), settings.clone(), &path, config(), parts()),
        Some(p) => Loaded::load_playback(
            root(),
            settings.clone(),
            &path,
            (config(), parts()),
            Arc::clone(p),
        ),
    }
    .unwrap();
    let mut b = bench(dir.path(), super::Decodes::default(), Spawner::SYSTEM);
    let mut sel = b.sel.take().unwrap();
    sel.screen.set_entries(vec![listed.clone()]);
    assert!(sel.screen.select_path(&path));
    let (charts, _) = crate::tests::on_rig_with(
        settings.clone(),
        Installers::default().spawn_bare(),
        |rig, _| {
            rig.adjust = None;
            rig.autoplay = false;
            rig.selection = Some(sel);
            match &playback {
                None => rig.entered_loading(&path),
                Some(p) => {
                    let now = bms_model::TimeSource::now(&rig.clock);
                    let d = game::Decision::begin(
                        now,
                        game::DecisionLifetime(1),
                        Some(game::DecisionShown::BuiltIn),
                        false,
                    );
                    let _d =
                        rig.entered_decision(&game::Pick::Replay(path.clone(), Arc::clone(p)), d);
                }
            }
            let entered = rig.render.loading_chart();
            loaded.begin_play();
            assert_eq!(
                outcome(rig.load_chart(&loaded, &mut game::Decision::off())),
                Loading::Ready
            );
            let read = rig.render.loading_chart();
            loaded.begin_play();
            let _handle = rig.begin_preparation(&loaded, loaded.prep_key());
            [entered, read, rig.render.loading_chart()].map(Option::unwrap)
        },
    );
    let [entered, read, prepared] = charts.map(loading);
    Seen {
        listed,
        entered,
        read,
        prepared,
        ready: ready(&loaded),
    }
}

#[test]
fn under_constant_every_loading_frame_shows_readys_speed_readouts_and_remaining_time() {
    let seen = through_ready(constant(), None);
    let summary = seen.listed.summary.unwrap();
    assert!(summary.tempo_min < summary.tempo_max);
    assert_ne!(seen.listed.tempo_main, Some(summary.tempo_start));
    assert_eq!(seen.entered, seen.ready);
    assert_eq!(seen.read, seen.ready);
    assert_eq!(seen.prepared, seen.ready);
}

#[test]
fn under_legacy_note_the_remaining_time_waits_for_the_chart_and_then_is_readys() {
    let seen = through_ready(legacy_note(), None);
    let library_end = seen.listed.summary.unwrap().last_note_end;
    assert_ne!(Some(game::finish_point(library_end)), seen.ready.remaining);
    assert_eq!(seen.entered.remaining, None);
    assert_eq!(
        Shown {
            remaining: seen.ready.remaining,
            ..seen.entered
        },
        seen.ready
    );
    assert_eq!(seen.read, seen.ready);
    assert_eq!(seen.prepared, seen.ready);
}

#[test]
fn a_replay_loads_under_its_records_assist_options_not_the_files() {
    let seen = through_ready(game::AssistSettings::default(), Some(constant().options()));
    assert_eq!(seen.entered, seen.ready);
    assert_eq!(seen.read, seen.ready);
    assert_eq!(seen.prepared, seen.ready);
}
