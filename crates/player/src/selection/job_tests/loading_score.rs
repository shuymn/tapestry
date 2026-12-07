use bms_model::Speed;
use game::coord::Spawner;
use game::{AppRig as _, Loading, Rig as _};
use skin_model::LoadingScore;

use super::{bench, loaded, on_rig, outcome, song};
use crate::render_side::tests::Installers;

enum Change {
    None,
    ChartReplaced,
    PresetOther,
}

struct Seen {
    chosen: Option<Option<LoadingScore>>,
    read: Option<Option<LoadingScore>>,
    prepared: Option<Option<LoadingScore>>,
    stored: LoadingScore,
    ready: LoadingScore,
}

fn through_ready(change: Change) -> Seen {
    let dir = tempfile::tempdir().unwrap();
    let path = song(dir.path(), "");
    let (lib, _) = library::Library::open(&dir.path().join("library.db")).unwrap();
    lib.scan(&[dir.path().join("song")], library::ScanOptions::default())
        .unwrap()
        .finish()
        .unwrap();
    let entry = lib.charts().unwrap().remove(0);
    if matches!(change, Change::ChartReplaced) {
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{text}#00112:0101\n#00213:01\n")).unwrap();
    }
    let mut loaded = loaded(dir.path(), &path, Speed::NORMAL);
    let preset = match change {
        Change::PresetOther => rules::lr2_style(),
        Change::None | Change::ChartReplaced => loaded.preset().clone(),
    };
    assert_eq!(
        replay::preset_hash(&preset) == replay::preset_hash(loaded.preset()),
        !matches!(change, Change::PresetOther)
    );
    let mut b = bench(dir.path(), super::Decodes::default(), Spawner::SYSTEM);
    let mut sel = b.sel.take().unwrap();
    sel.screen.set_entries(vec![entry.clone()]);
    assert!(sel.screen.select_path(&path));
    sel.screen.set_bests_preset(Some(preset));
    sel.screen.set_bests(std::collections::HashMap::from([(
        entry.sha256,
        library::Score {
            plays: 1,
            clears: 0,
            best: Some(library::Best {
                ex: 2,
                ..Default::default()
            }),
        },
    )]));
    let stored = super::super::loading_score(
        &sel.screen,
        &path,
        false,
        false,
        game::PlayerSettings::default().target,
    )
    .unwrap()
    .score;
    on_rig(sel, &Installers::default(), false, |rig| {
        rig.entered_loading(&path);
        let chosen = rig.render.loading_score();
        assert_eq!(
            outcome(rig.load_chart(&loaded, &mut game::Decision::off())),
            Loading::Ready
        );
        let read = rig.render.loading_score();
        loaded.begin_play();
        let _handle = rig.begin_preparation(&loaded, loaded.prep_key());
        let prepared = rig.render.loading_score();
        let attempt = loaded.attempt();
        let notes = loaded
            .chart()
            .lanes
            .iter()
            .flatten()
            .filter(|n| !matches!(n.kind, bms_model::NoteKind::Mine { .. }))
            .count();
        Seen {
            chosen,
            read,
            prepared,
            stored,
            ready: LoadingScore {
                best: attempt.score.best,
                target: attempt.score.target,
                targets: u32::try_from(notes).unwrap(),
            },
        }
    })
}

#[test]
fn a_matching_choice_shows_its_stored_best_from_the_charts_read() {
    let seen = through_ready(Change::None);
    assert_eq!(seen.chosen, Some(None));
    assert_eq!(seen.read, Some(Some(seen.stored)));
    assert_eq!(seen.prepared, Some(Some(seen.ready)));
}

#[test]
fn a_chart_replaced_before_the_list_refreshes_never_shows_the_old_best() {
    let seen = through_ready(Change::ChartReplaced);
    assert_ne!(seen.stored.targets, seen.ready.targets);
    assert_eq!(seen.chosen, Some(None));
    assert_eq!(seen.read, Some(None));
    assert_eq!(seen.prepared, Some(Some(seen.ready)));
}

#[test]
fn a_preset_other_than_the_choices_never_shows_the_choices_best() {
    let seen = through_ready(Change::PresetOther);
    assert_ne!(seen.stored, seen.ready);
    assert_eq!(seen.chosen, Some(None));
    assert_eq!(seen.read, Some(None));
    assert_eq!(seen.prepared, Some(Some(seen.ready)));
}
