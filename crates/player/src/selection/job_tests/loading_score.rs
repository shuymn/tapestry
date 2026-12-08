use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bms_model::TimeUs;
use game::coord::Spawner;
use game::{AppRig as _, DataRoot, Loaded, Loading, Rig as _};
use rules::RulePreset;
use skin_model::LoadingScore;

use super::{bench, on_rig, outcome, settings, song};
use crate::render_side::tests::Installers;

struct Answers(Vec<([u8; 32], Option<u32>)>);

impl game::RecordSink for Answers {
    fn save(&mut self, _: &replay::PlayRecord) -> Result<game::RecordRef, game::SaveError> {
        Err(std::io::Error::other("not saved").into())
    }

    fn best_before(&mut self, key: &game::BestKey, _: &RulePreset) -> game::BestLookup {
        self.0.iter().find(|(h, _)| *h == key.preset_sha256).map_or(
            game::BestLookup::Unavailable,
            |&(_, ex)| match ex {
                Some(ex) => game::BestLookup::Known(game::BestScore {
                    ex: Some(ex),
                    ..game::BestScore::default()
                }),
                None => game::BestLookup::KnownEmpty,
            },
        )
    }
}

fn mine() -> RulePreset {
    let mut preset = rules::tapestry();
    preset.id = "mine".to_owned();
    preset
}

fn reloaded() -> RulePreset {
    let mut late = mine();
    for t in [&mut late.tables.keys, &mut late.tables.scratch] {
        t.windows.bad.late = TimeUs(400_000);
    }
    late
}

fn write_mine(dir: &Path, preset: &RulePreset, later: bool) {
    let presets = DataRoot::new(dir.join("app")).presets();
    std::fs::create_dir_all(&presets).unwrap();
    let file = presets.join("mine.toml");
    std::fs::write(&file, game::preset_to_toml(preset)).unwrap();
    if later {
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(60))
            .unwrap();
    }
}

fn loaded_on_mine(
    dir: &Path,
    path: &Path,
    best: Option<u32>,
    playback: Option<Arc<game::Playback>>,
) -> Loaded {
    let mut settings = settings();
    settings.player.preset = "mine".to_owned();
    let config = crate::session_config(replay::ReceiveMethod::Scripted, None);
    let parts = game::Parts {
        records: Some(Box::new(Answers(vec![
            (replay::preset_hash(&mine()), best),
            (replay::preset_hash(&reloaded()), Some(9)),
        ]))),
        ..game::Parts::unsaved(&settings.player)
    };
    let root = DataRoot::new(dir.join("app"));
    match playback {
        None => Loaded::load(root, settings, path, config, parts),
        Some(p) => Loaded::load_playback(root, settings, path, (config, parts), p),
    }
    .unwrap()
}

fn ready_of(loaded: &Loaded) -> LoadingScore {
    let attempt = loaded.attempt();
    let notes = loaded
        .chart()
        .lanes
        .iter()
        .flatten()
        .filter(|n| !matches!(n.kind, bms_model::NoteKind::Mine { .. }))
        .count();
    LoadingScore {
        best: attempt.score.best,
        target: attempt.score.target,
        targets: u32::try_from(notes).unwrap(),
    }
}

enum Change {
    None,
    ChartReplaced,
    PresetOther,
    Reloaded,
    NoBestRow,
    ChargeNote,
}

struct Seen {
    entered: Option<Option<LoadingScore>>,
    read: Option<Option<LoadingScore>>,
    prepared: Option<Option<LoadingScore>>,
    ready: LoadingScore,
    listed: library::ChartEntry,
}

fn through_ready(change: &Change) -> Seen {
    let dir = tempfile::tempdir().unwrap();
    let path = if matches!(change, Change::ChargeNote) {
        let path = song(
            dir.path(),
            "#LNTYPE 1
#LNMODE 2
",
        );
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            format!(
                "{text}#00251:0101
"
            ),
        )
        .unwrap();
        path
    } else {
        song(dir.path(), "")
    };
    let (lib, _) = library::Library::open(&dir.path().join("library.db")).unwrap();
    lib.scan(&[dir.path().join("song")], library::ScanOptions::default())
        .unwrap()
        .finish()
        .unwrap();
    let listed = lib.charts().unwrap().remove(0);
    if matches!(change, Change::ChartReplaced) {
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{text}#00112:0101\n#00213:01\n")).unwrap();
    }
    write_mine(dir.path(), &mine(), false);
    let best = (!matches!(change, Change::NoBestRow)).then_some(5);
    let mut loaded = loaded_on_mine(dir.path(), &path, best, None);
    let mut b = bench(dir.path(), super::Decodes::default(), Spawner::SYSTEM);
    let mut sel = b.sel.take().unwrap();
    sel.screen.set_entries(vec![listed.clone()]);
    assert!(sel.screen.select_path(&path));
    sel.screen.set_bests_preset(Some(match change {
        Change::PresetOther => rules::lr2_style(),
        Change::None
        | Change::ChartReplaced
        | Change::Reloaded
        | Change::NoBestRow
        | Change::ChargeNote => mine(),
    }));
    sel.screen.set_bests(
        bms_model::LnMode::Ln,
        std::collections::HashMap::from([(
            listed.sha256,
            library::Score {
                assist: None,
                plays: 1,
                clears: 0,
                best: Some(library::Best {
                    ex: 2,
                    ..Default::default()
                }),
            },
        )]),
    );
    on_rig(sel, &Installers::default(), false, |rig| {
        rig.entered_loading(&path);
        let entered = rig.render.loading_score();
        loaded.begin_play();
        assert_eq!(
            outcome(rig.load_chart(&loaded, &mut game::Decision::off())),
            Loading::Ready
        );
        let read = rig.render.loading_score();
        if matches!(change, Change::Reloaded) {
            write_mine(dir.path(), &reloaded(), true);
        }
        loaded.begin_play();
        let _handle = rig.begin_preparation(&loaded, loaded.prep_key());
        Seen {
            entered,
            read,
            prepared: rig.render.loading_score(),
            ready: ready_of(&loaded),
            listed,
        }
    })
}

#[test]
fn the_loading_best_and_target_are_readys_from_the_charts_read() {
    let seen = through_ready(&Change::None);
    assert_eq!(seen.ready.best, 5);
    assert_eq!(seen.entered, Some(None));
    assert_eq!(seen.read, Some(Some(seen.ready)));
    assert_eq!(seen.prepared, Some(Some(seen.ready)));
}

#[test]
fn a_chart_replaced_before_the_list_refreshes_shows_the_charts_own_best() {
    let seen = through_ready(&Change::ChartReplaced);
    let summary = seen.listed.summary.unwrap();
    assert_ne!(
        seen.ready.targets,
        summary.taps.saturating_add(summary.longs)
    );
    assert_eq!(seen.read, Some(Some(seen.ready)));
    assert_eq!(seen.prepared, Some(Some(seen.ready)));
}

#[test]
fn a_list_on_another_preset_never_shows_its_best() {
    let seen = through_ready(&Change::PresetOther);
    assert_eq!(seen.ready.best, 5);
    assert_eq!(seen.read, Some(Some(seen.ready)));
    assert_eq!(seen.prepared, Some(Some(seen.ready)));
}

#[test]
fn a_preset_reloaded_while_loading_replaces_the_best_and_target() {
    let seen = through_ready(&Change::Reloaded);
    assert_eq!(seen.ready.best, 9);
    let Some(Some(read)) = seen.read else {
        panic!("{:?}", seen.read);
    };
    assert_eq!(read.best, 5);
    assert_eq!(seen.prepared, Some(Some(seen.ready)));
}

#[test]
fn a_chart_with_no_best_row_shows_best_zero_and_readys_target() {
    let seen = through_ready(&Change::NoBestRow);
    assert_eq!(seen.ready.best, 0);
    assert_eq!(seen.entered, Some(None));
    assert_eq!(seen.read, Some(Some(seen.ready)));
    assert_eq!(seen.prepared, Some(Some(seen.ready)));
}

#[test]
fn a_replay_through_the_held_loading_shows_no_best_or_target() {
    let dir = tempfile::tempdir().unwrap();
    let path = song(dir.path(), "");
    write_mine(dir.path(), &mine(), false);
    let identity = loaded_on_mine(dir.path(), &path, Some(5), None)
        .chart()
        .identity
        .clone();
    let mut record = crate::selection::tests::slot_record(identity.sha256);
    record.chart.identity = identity.clone();
    record.chart.identity.loader_version = bms_parser::LOADER_VERSION;
    record.status.finalized = TimeUs(60_000_000);
    let playback =
        Arc::new(game::playback(game::ReplaySlot::ALL[0], record, &identity.sha256).unwrap());
    let mut loaded = loaded_on_mine(dir.path(), &path, Some(5), Some(Arc::clone(&playback)));
    let mut b = bench(dir.path(), super::Decodes::default(), Spawner::SYSTEM);
    let mut sel = b.sel.take().unwrap();
    sel.screen.set_bests_preset(Some(playback.preset.clone()));
    let seen = on_rig(sel, &Installers::default(), false, |rig| {
        let now = bms_model::TimeSource::now(&rig.clock);
        let d = game::Decision::begin(
            now,
            game::DecisionLifetime(1),
            Some(game::DecisionShown::BuiltIn),
            false,
        );
        let _d = rig.entered_decision(&game::Pick::Replay(path.clone(), playback), d);
        let entered = rig.render.loading_score();
        loaded.begin_play();
        assert_eq!(
            outcome(rig.load_chart(&loaded, &mut game::Decision::off())),
            Loading::Ready
        );
        let read = rig.render.loading_score();
        loaded.begin_play();
        let _handle = rig.begin_preparation(&loaded, loaded.prep_key());
        [entered, read, rig.render.loading_score()]
    });
    assert_eq!(seen, [Some(None); 3]);
}

#[test]
fn a_charge_note_charts_loading_target_counts_each_long_note_twice() {
    let seen = through_ready(&Change::ChargeNote);
    let read = seen.read.flatten().unwrap();
    assert_eq!(read.targets, 3);
    assert_eq!(read.best, seen.ready.best);
    assert_eq!(read.target, seen.ready.target);
    assert_eq!(seen.prepared.flatten(), Some(read));
}
