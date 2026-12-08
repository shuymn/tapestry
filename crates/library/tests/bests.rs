//! Personal bests (design.md "Personal Bests"): live plays and the bests
//! phase of a scan pass count saved records of self-made charts, by one
//! ingest, under the stored interpretation.

mod common;

use std::fs;

use bms_model::Speed;
use common::{
    CHART, Fixture, MS, RANDOM_CHART, TOTALS_CHART, contribution, hex, hits, key, played,
    record_of, refused, score_of, sql, tables, totals_hits,
};
use eval::ComboLamp;
use library::{
    AssistLamp, Best, BestsState, Ineligible, Ingested, PlayId, Score, ShownLamp, Totals, Tuple,
};
use replay::{EndStatus, InitialGauge, PlayRecord, PlayType, Practice};

/// A database of the version before: deleted and rebuilt; its loudness goes,
/// the bests come back from the records, whose bytes do not change.
#[test]
fn schema_5_is_rebuilt_with_its_bests_from_the_records() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    let record = played(0);
    let (rel, file) = fx.save(&record, "1-1.tprl");
    fx.live(&lib, &rel, CHART, &record);
    let best = score_of(&lib, &record).unwrap();
    let loudness_key = library::LoudnessKey {
        chart_sha256: [1; 32],
        loader_version: 1,
        sounds: [2; 32],
        mixer_version: 1,
        analysis_version: 1,
        rate: 48_000,
    };
    let mut lib = lib;
    lib.store_loudness(
        &loudness_key,
        &library::LoudnessRow {
            integrated: None,
            true_peak: 1.0,
            over_range: false,
        },
    )
    .unwrap();
    drop(lib);
    let bytes = fs::read(&file).unwrap();
    sql(&fx.db(), "PRAGMA user_version = 5");

    let (lib, opened) = library::Library::open(&fx.db()).unwrap();
    assert_eq!(opened, library::Opened::Rebuilt { old_version: 5 });
    assert!(lib.charts().unwrap().is_empty());
    assert_eq!(lib.loudness(&loudness_key).unwrap(), None);
    assert_eq!(score_of(&lib, &record), None);
    lib.request_bests_pass().unwrap();
    let report = fx.pass(&lib);
    assert_eq!(report.read, 1);
    assert_eq!(score_of(&lib, &record), Some(best));
    assert_eq!(fs::read(&file).unwrap(), bytes);
}

#[test]
fn completed_full_play_updates_the_best() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    // 30 ms late: every note GREAT (EX 3), still a
    // FULL COMBO with both tapestry gauges cleared.
    let first = played(30);
    let (rel, _) = fx.save(&first, "1-1.tprl");
    let Ingested::Counted { previous, current } = fx.live(&lib, &rel, CHART, &first) else {
        panic!("not counted");
    };
    assert_eq!(previous, None);
    // The play kept: its own breakdown, under its body hash.
    let late_play = current.best.as_ref().unwrap().play;
    assert_eq!(
        late_play.body_sha256,
        PlayId::of(String::new(), &first, 0, 0).body_sha256
    );
    assert_eq!(
        (late_play.notes, late_play.ex, late_play.max_combo),
        (3, 3, 3)
    );
    assert_eq!(late_play.counts, [0, 3, 0, 0, 0]);
    assert_eq!(late_play.late, [0, 3, 0, 0, 0]);
    let late = Score {
        assist: None,
        plays: 1,
        clears: 1,
        best: Some(Best {
            ex: 3,
            bp: 0,
            max_combo: 3,
            cleared: vec![0b11],
            combo_lamp: ComboLamp::Perfect,
            play: late_play,
        }),
    };
    assert_eq!(current, late);
    assert_eq!(score_of(&lib, &first), Some(late.clone()));
    // On time: every note PERFECT, which raises the EX.
    let better = played(0);
    let (rel, _) = fx.save(&better, "2-1.tprl");
    let Ingested::Counted { previous, current } = fx.live(&lib, &rel, CHART, &better) else {
        panic!("not counted");
    };
    assert_eq!(previous, Some(late));
    let best_play = current.best.as_ref().unwrap().play;
    assert_eq!((best_play.ex, best_play.counts), (6, [3, 0, 0, 0, 0]));
    let best = Score {
        assist: None,
        plays: 2,
        clears: 2,
        best: Some(Best {
            ex: 6,
            bp: 0,
            max_combo: 3,
            cleared: vec![0b11],
            combo_lamp: ComboLamp::Max,
            play: best_play,
        }),
    };
    assert_eq!(current, best);
    // A worse play, its long note released early and its last tap
    // missed, changes only the count.
    let mut worse = played(0);
    worse.events.truncate(3);
    worse.events.push(key(2, 3_010 * MS, 0));
    let (rel, _) = fx.save(&worse, "3-1.tprl");
    fx.live(&lib, &rel, CHART, &worse);
    let after = score_of(&lib, &first).unwrap();
    assert_eq!(after.plays, 3);
    assert_eq!(after.best, best.best);
}

#[test]
fn played_to_end_with_overflow_sets_no_best() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    let mut record = played(0);
    record.status.incomplete.overflow = true;
    let (rel, _) = fx.save(&record, "1-1.tprl");
    let c = contribution(&fx.records, &rel, CHART, &record);
    assert_eq!(c.ineligible, Some(Ineligible::Incomplete));
    assert_eq!(c.best, None);
    lib.best_writer().unwrap().ingest(&c).unwrap();
    assert_eq!(
        score_of(&lib, &record),
        Some(Score {
            assist: None,
            plays: 1,
            clears: 0,
            best: None
        })
    );
}

#[test]
fn an_assisted_play_sets_only_its_lamp_live_and_when_rebuilt() {
    let assisted = || {
        let mut record = played(0);
        record.assist.expand_judge = true;
        record
    };
    let only_lamp = Score {
        plays: 1,
        clears: 0,
        best: None,
        assist: Some(AssistLamp::Cleared),
    };
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    let record = assisted();
    let (rel, _) = fx.save(&record, "1-1.tprl");
    let c = contribution(&fx.records, &rel, CHART, &record);
    assert_eq!(c.ineligible, Some(Ineligible::Assisted));
    assert_eq!(
        (&c.best, c.clear, c.assist),
        (&None, false, Some(AssistLamp::Cleared))
    );
    fx.live(&lib, &rel, CHART, &record);
    let live = score_of(&lib, &record).unwrap();
    assert_eq!(live, only_lamp);
    assert_eq!(live.lamp(), Some(ShownLamp::Assist));

    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    fx.save(&assisted(), "1-1.tprl");
    lib.request_bests_pass().unwrap();
    fx.pass(&lib);
    assert_eq!(score_of(&lib, &record), Some(only_lamp));
}

#[test]
fn options_that_do_not_apply_leave_an_ordinary_play() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    let mut record = played(0);
    record.assist = bms_model::AssistOptions {
        judge_area: true,
        mark_note: true,
        no_mine: true,
        constant: true,
        bpm_guide: true,
        ..bms_model::AssistOptions::NONE
    };
    let (rel, _) = fx.save(&record, "1-1.tprl");
    let c = contribution(&fx.records, &rel, CHART, &record);
    assert_eq!((c.ineligible, c.assist), (None, None));
    assert!(c.best.is_some() && c.clear);
}

/// A round of section repeat of `record`'s chart from 1.5 s to 4.5 s.
fn section_round(mut record: PlayRecord) -> PlayRecord {
    let preset = rules::tapestry();
    record.play_type = PlayType::SectionRepeat(Practice {
        start: bms_model::TimeUs(1_500 * MS),
        end: bms_model::TimeUs(4_500 * MS),
        lead_in: bms_model::TimeUs(1_000 * MS),
        attempt: 1,
        initial_gauges: preset
            .gauges
            .iter()
            .map(|g| InitialGauge {
                id: g.id.clone(),
                value: g.start,
            })
            .collect(),
    });
    record
}

/// `CHART` played at 1.5×, its input on time in real time.
fn at_speed() -> PlayRecord {
    let dir = tempfile::tempdir().unwrap();
    let speed = Speed::FASTEST;
    let opts = bms_parser::LoadOptions {
        speed,
        ..bms_parser::LoadOptions::default()
    };
    let chart = bms_parser::load_bms(CHART.as_bytes(), dir.path(), &opts)
        .unwrap()
        .chart;
    let mut record = played(0);
    record.chart.identity = chart.identity;
    record.speed = speed;
    record.events = hits(0)
        .into_iter()
        .map(|mut e| {
            e.received = bms_model::TimeUs(e.received.0 * 2 / 3);
            e
        })
        .collect();
    record
}

#[test]
fn only_eligible_plays_set_bests() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    let mut midway = played(0);
    midway.status.end = EndStatus::EndedMidway;
    midway.status.finalized = bms_model::TimeUs(2_500 * MS);
    let mut suspend = played(0);
    suspend.status.incomplete.suspend = true;
    let cases = [
        (midway, Ineligible::EndedMidway),
        (suspend, Ineligible::Incomplete),
        (section_round(played(0)), Ineligible::NotFullPlay),
        (at_speed(), Ineligible::NotNormalSpeed),
    ];
    for (n, (record, reason)) in cases.into_iter().enumerate() {
        let (rel, _) = fx.save(&record, &format!("{n}-1.tprl"));
        let c = contribution(&fx.records, &rel, CHART, &record);
        assert_eq!(c.ineligible, Some(reason), "{reason:?}");
        assert_eq!(c.best, None, "{reason:?}");
        let before = score_of(&lib, &record).map_or(0, |s| s.plays);
        lib.best_writer().unwrap().ingest(&c).unwrap();
        let after = score_of(&lib, &record).unwrap();
        assert_eq!((after.plays, after.best), (before + 1, None), "{reason:?}");
        // Played through with every note hit, yet no clear: not eligible.
        assert_eq!((c.clear, after.clears), (false, 0), "{reason:?}");
    }
    // Unverified: refused, so no row at all, and a catch-up does not
    // count it either.
    let mut unverified = played(0);
    unverified.versions.evaluator += 1;
    let other = Fixture::new();
    other.chart("a.bms", CHART);
    other.save(&unverified, "1-1.tprl");
    let lib = other.open();
    let report = other.pass(&lib);
    assert_eq!(report.bests.refused.evaluator, 1);
    assert_eq!(score_of(&lib, &unverified), None);
    assert!(library::ineligible(&unverified, None, true) == Some(Ineligible::Unverified));
}

#[test]
fn played_to_end_claim_without_completion_sets_no_best() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    // It claims to have ended played to the end, yet its watermark stops
    // before the last note: its evaluation does not complete.
    let mut record = played(0);
    record.status.finalized = bms_model::TimeUs(3_000 * MS);
    let (rel, _) = fx.save(&record, "1-1.tprl");
    let c = contribution(&fx.records, &rel, CHART, &record);
    assert_eq!(c.ineligible, Some(Ineligible::EndMismatch));
    // The rebuild agrees.
    lib.request_bests_pass().unwrap();
    fx.pass(&lib);
    assert_eq!(
        score_of(&lib, &record),
        Some(Score {
            assist: None,
            plays: 1,
            clears: 0,
            best: None
        })
    );
}

/// Seeds whose draws give `RANDOM_CHART` one tap on key 3 and two.
fn random_seeds() -> (u64, u64) {
    let dir = tempfile::tempdir().unwrap();
    let notes = |seed| {
        let opts = bms_parser::LoadOptions {
            seed,
            ..bms_parser::LoadOptions::default()
        };
        let c = bms_parser::load_bms(RANDOM_CHART.as_bytes(), dir.path(), &opts)
            .unwrap()
            .chart;
        c.lanes.iter().map(Vec::len).sum::<usize>()
    };
    let one = (0..64).find(|&s| notes(s) == 3).unwrap();
    let two = (0..64).find(|&s| notes(s) == 4).unwrap();
    (one, two)
}

/// A play of each draw of `RANDOM_CHART`: the 3-note draw with every note
/// 30 ms late (EX 3, BP 0, FULL COMBO), and the 4-note draw with three on
/// time and its last note missed (EX 6, BP 1).
fn random_plays() -> [PlayRecord; 2] {
    let (one, two) = random_seeds();
    // Keys 1 and 3 at 2 s and key 1 at 4 s, each held 50 ms.
    let hits = |late: i64| {
        let at = |t: i64| t * MS + late;
        vec![
            key(1, at(2_000), 1),
            key(3, at(2_000), 1),
            key(1, at(2_050), 0),
            key(3, at(2_050), 0),
            key(1, at(4_000), 1),
            key(1, at(4_050), 0),
        ]
    };
    let short = hits(30 * MS);
    let long = hits(0);
    [
        record_of(RANDOM_CHART, one, short),
        record_of(RANDOM_CHART, two, long),
    ]
}

#[test]
fn random_chart_draws_share_the_file_best() {
    let fx = Fixture::new();
    fx.chart("r.bms", RANDOM_CHART);
    let lib = fx.open();
    fx.pass(&lib);
    let plays = random_plays();
    assert_ne!(
        plays[0].chart.identity.resolved_hash,
        plays[1].chart.identity.resolved_hash
    );
    let mut bests = Vec::new();
    let mut saved = Vec::new();
    for (n, record) in plays.iter().enumerate() {
        let (rel, _) = fx.save(record, &format!("{n}-1.tprl"));
        let c = contribution(&fx.records, &rel, RANDOM_CHART, record);
        assert_eq!(c.ineligible, None);
        bests.push(c.best.clone().unwrap());
        saved.push((rel, record));
    }
    assert_eq!(
        (bests[0].ex, bests[0].bp, bests[0].combo_lamp),
        (3, 0, ComboLamp::Perfect)
    );
    assert_eq!(
        (bests[1].ex, bests[1].bp, bests[1].combo_lamp),
        (6, 1, ComboLamp::None)
    );
    // Each value comes from the draw that holds it: EX from the longer one,
    // BP and FULL COMBO from the shorter one.
    let merged = Score {
        assist: None,
        plays: 2,
        clears: 2,
        best: Some(Best {
            ex: 6,
            bp: 0,
            max_combo: bests[0].max_combo.max(bests[1].max_combo),
            // The breakdown is the longer draw's, whose EX is the best.
            play: bests[1].play,
            cleared: bests[0]
                .cleared
                .iter()
                .zip(&bests[1].cleared)
                .map(|(a, b)| a | b)
                .collect(),
            combo_lamp: ComboLamp::Perfect,
        }),
    };
    // Live plays in the reverse of the order the rebuild lists them.
    for (rel, record) in saved.iter().rev() {
        fx.live(&lib, rel, RANDOM_CHART, record);
    }
    assert_eq!(score_of(&lib, &plays[0]), Some(merged.clone()));
    drop(lib);
    sql(&fx.db(), "UPDATE meta SET bests = bests + 1");
    let lib = fx.open();
    assert!(matches!(lib.bests_state(), BestsState::Invalidated { .. }));
    assert_eq!(score_of(&lib, &plays[0]), None);
    let report = fx.pass(&lib);
    assert_eq!(report.bests.counted, 2);
    assert_eq!(score_of(&lib, &plays[0]), Some(merged));
}

#[test]
fn live_and_rebuild_values_agree() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    // 30 ms late: GREATs, still a FULL COMBO.
    let record = played(30);
    let (rel, _) = fx.save(&record, "1-1.tprl");
    fx.live(&lib, &rel, CHART, &record);
    let live = score_of(&lib, &record).unwrap();
    drop(lib);
    sql(&fx.db(), "UPDATE meta SET bests = bests + 1");
    let lib = fx.open();
    fx.pass(&lib);
    let rebuilt = score_of(&lib, &record).unwrap();
    assert_eq!(rebuilt, live);
    assert!(live.best.as_ref().unwrap().ex < 6);
}

#[test]
fn version_change_invalidates_bests_without_schema_change() {
    for field in ["replay_format", "canonical", "evaluator", "loader", "bests"] {
        let fx = Fixture::new();
        fx.chart("a.bms", CHART);
        let record = played(0);
        fx.save(&record, "1-1.tprl");
        // A record refused for good: stored in `refused`.
        let mut old = played(0);
        old.versions.evaluator += 1;
        fx.save(&old, "2-1.tprl");
        let lib = fx.open();
        fx.pass(&lib);
        let counted = score_of(&lib, &record).unwrap();
        assert_eq!(counted.plays, 1);
        assert_eq!(refused(&fx.db()).len(), 1, "{field}");
        drop(lib);
        sql(&fx.db(), &format!("UPDATE meta SET {field} = {field} + 1"));
        let (lib, opened) = library::Library::open(&fx.db()).unwrap();
        assert_eq!(opened, library::Opened::Current, "{field}");
        let BestsState::Invalidated { old: Some(old) } = lib.bests_state() else {
            panic!("{field}: {:?}", lib.bests_state());
        };
        assert_ne!(old, Tuple::current(), "{field}");
        // The tables empty before any scan, and a catch-up pending.
        assert_eq!(tables(&fx.db()), (Vec::new(), Vec::new()), "{field}");
        assert_eq!(refused(&fx.db()), Vec::<String>::new(), "{field}");
        assert!(lib.bests_pending().unwrap());
        fx.pass(&lib);
        assert_eq!(score_of(&lib, &record), Some(counted), "{field}");
        assert_eq!(refused(&fx.db()).len(), 1, "{field}");
        assert!(!lib.bests_pending().unwrap());
        drop(lib);
        let (lib, _) = library::Library::open(&fx.db()).unwrap();
        assert_eq!(lib.bests_state(), BestsState::Current, "{field}");
    }
}

/// `record` encoded with zstd at `level`.
fn compressed(record: &PlayRecord, level: i32) -> Vec<u8> {
    let body = replay::body_bytes(record);
    let mut out = replay::MAGIC.to_vec();
    out.extend_from_slice(&replay::FORMAT_VERSION.to_le_bytes());
    out.push(1);
    out.extend_from_slice(&u32::try_from(body.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&zstd::bulk::compress(&body, level).unwrap());
    out
}

/// The totals of `n` plays of `played(0)`: three PERFECTs each (two taps
/// and the long note), the tap at 4 s the last judged note, every play a
/// clear.
fn on_time(n: u64) -> Totals {
    Totals {
        plays: n,
        clears: n,
        counts: [3 * n, 0, 0, 0, 0],
        play_us: 4_000_000 * n,
    }
}

#[test]
fn ingest_is_idempotent() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    let record = played(0);
    let plays = |lib: &library::Library| score_of(lib, &record).unwrap().plays;
    // Live twice.
    let (rel, path) = fx.save(&record, "1-1.tprl");
    fx.live(&lib, &rel, CHART, &record);
    assert_eq!(
        fx.live(&lib, &rel, CHART, &record),
        Ingested::AlreadyCounted
    );
    assert_eq!(plays(&lib), 1);
    assert_eq!(lib.totals().unwrap(), on_time(1));
    // Live, then a catch-up.
    lib.request_bests_pass().unwrap();
    let report = fx.pass(&lib);
    assert_eq!(report.bests.counted, 0);
    assert_eq!(plays(&lib), 1);
    // Rewritten at its path, compressed otherwise: the same play.
    let other = compressed(&record, 1);
    assert_ne!(other, fs::read(&path).unwrap());
    fs::write(&path, other).unwrap();
    lib.request_bests_pass().unwrap();
    let report = fx.pass(&lib);
    assert_eq!((report.bests.counted, report.bests.already), (0, 1));
    assert_eq!(plays(&lib), 1);
    assert_eq!(lib.totals().unwrap(), on_time(1));
    // An identical play saved as a second file counts.
    fx.save(&record, "2-2.tprl");
    lib.request_bests_pass().unwrap();
    fx.pass(&lib);
    assert_eq!(plays(&lib), 2);
    // A byte copy under another name counts again, as documented.
    fs::copy(&path, path.with_file_name("3-3.tprl")).unwrap();
    lib.request_bests_pass().unwrap();
    fx.pass(&lib);
    assert_eq!(plays(&lib), 3);
    // Another play written at a counted path is another play.
    let late = played(30);
    fx.save(&late, "1-1.tprl");
    lib.request_bests_pass().unwrap();
    let report = fx.pass(&lib);
    assert_eq!(report.bests.counted, 1);
    assert_eq!(plays(&lib), 4);
    // Three on time, and one with every note 30 ms late: GREATs.
    let mut totals = on_time(4);
    totals.counts = [9, 3, 0, 0, 0];
    assert_eq!(lib.totals().unwrap(), totals);
}

#[test]
fn rebuild_from_records_skips_refused() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    // Resolves to another chart than the record's.
    let edited = "#BPM 120\n#LNTYPE 1\n#00111:01\n#00211:0101\n#00152:0101\n";
    let valid = played(0);
    let (_, truncated) = fx.save(&valid, "1-1.tprl");
    let bytes = fs::read(&truncated).unwrap();
    fs::write(&truncated, &bytes[..bytes.len() / 2]).unwrap();
    let mut evaluator = played(0);
    evaluator.versions.evaluator += 1;
    fx.save(&evaluator, "2-1.tprl");
    let missing = record_of("#BPM 120\n#00111:01\n#00211:01\n#00311:01\n", 0, hits(0));
    fx.save(&missing, "1-1.tprl");
    let mut resolved = played(0);
    let dir = tempfile::tempdir().unwrap();
    resolved.chart.identity.resolved_hash = bms_parser::load_bms(
        edited.as_bytes(),
        dir.path(),
        &bms_parser::LoadOptions::default(),
    )
    .unwrap()
    .chart
    .identity
    .resolved_hash;
    fx.save(&resolved, "3-1.tprl");
    fx.save(&valid, "4-1.tprl");
    let lib = fx.open();
    let report = fx.pass(&lib).bests;
    let r = report.refused;
    assert_eq!(
        (r.decode, r.evaluator, r.chart_not_in_library, r.resolved),
        (1, 1, 1, 1),
        "{report:?}"
    );
    assert_eq!(r.total(), 4);
    assert_eq!(report.counted, 1);
    assert!(report.enumeration_complete);
    assert_eq!(score_of(&lib, &valid).unwrap().plays, 1);
    // The refused records add nothing.
    assert_eq!(lib.totals().unwrap(), on_time(1));
    let (counted, _) = tables(&fx.db());
    assert_eq!(counted.len(), 1);
    assert_eq!(
        counted[0].0,
        format!("{}/4-1.tprl", hex(&valid.chart.identity.sha256))
    );
    // The next catch-up skips the terminal refusals by their stamps and
    // retries the record waiting for its chart.
    lib.request_bests_pass().unwrap();
    let again = fx.pass(&lib).bests;
    assert_eq!(again.skipped_refused, 3, "{again:?}");
    assert_eq!(again.refused.chart_not_in_library, 1);
    assert_eq!(again.refused.total(), 1);
    assert_eq!(again.skipped_unchanged, 1);
    assert_eq!(again.counted, 0);
    assert_eq!(lib.totals().unwrap(), on_time(1));
}

#[test]
fn full_combo_needs_no_combo_break_including_empty_poor() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    let fc = |record: &PlayRecord, name: &str| {
        let (rel, _) = fx.save(record, name);
        contribution(&fx.records, &rel, CHART, record)
            .best
            .unwrap()
            .combo_lamp
            != ComboLamp::None
    };
    assert!(fc(&played(0), "1-1.tprl"));
    // A press of key 1 300 ms before its note at 4 s: past the BAD window,
    // within the empty POOR range, so an empty POOR. It sets the FULL
    // COMBO apart only when the preset says it breaks the combo, whether
    // or not it is also counted as a POOR.
    let mut n = 1;
    for breaks_combo in [false, true] {
        for counted in [false, true] {
            let mut preset = rules::tapestry();
            preset.empty_poor.breaks_combo = breaks_combo;
            preset.empty_poor.counted = counted;
            let mut empty = played(0);
            let at = empty
                .events
                .iter()
                .position(|e| e.received.0 >= 3_700 * MS)
                .unwrap();
            empty.events.insert(at, key(1, 3_700 * MS, 1));
            empty.events.insert(at + 1, key(1, 3_710 * MS, 0));
            empty.preset = replay::PresetRecord::of(&preset);
            n += 1;
            let (rel, _) = fx.save(&empty, &format!("{n}-1.tprl"));
            let c = contribution(&fx.records, &rel, CHART, &empty);
            let dir = tempfile::tempdir().unwrap();
            let chart =
                replay::verify::load_recorded_chart(&empty, CHART.as_bytes(), dir.path()).unwrap();
            let tally = replay::verify::evaluate_record(&empty, &chart, None)
                .unwrap()
                .evaluation
                .tally;
            assert_eq!(tally.empty_poor, 1, "{breaks_combo} {counted}");
            assert_eq!(tally.counts.poor, u32::from(counted));
            assert_eq!(
                c.best.unwrap().combo_lamp != ComboLamp::None,
                !breaks_combo,
                "{breaks_combo} {counted}"
            );
        }
    }
    // A missed note breaks it.
    let mut missed = played(0);
    missed.events.retain(|e| e.received.0 < 3_500 * MS);
    assert!(!fc(&missed, "9-1.tprl"));
}

#[test]
fn catch_up_from_current_counts_new_records() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    assert!(!lib.bests_pending().unwrap());
    drop(lib);
    // Saved while no library was open (`tapestry play`).
    let record = played(0);
    fx.save(&record, "1-1.tprl");
    let lib = fx.open();
    assert_eq!(lib.bests_state(), BestsState::Current);
    // The launch's request makes the pass count it; the charts are
    // unchanged, so nothing else would.
    lib.request_bests_pass().unwrap();
    let report = fx.pass(&lib);
    assert_eq!(report.read, 0);
    assert_eq!(report.bests.counted, 1);
    assert_eq!(score_of(&lib, &record).unwrap().plays, 1);
    assert_eq!(lib.totals().unwrap(), on_time(1));
}

#[test]
fn catch_up_from_pending_resumes() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    let record = played(0);
    fx.save(&record, "1-1.tprl");
    lib.request_bests_pass().unwrap();
    // The run ends before any pass: the request stays pending at the next
    // opening, which keeps it.
    drop(lib);
    let lib = fx.open();
    assert!(lib.bests_pending().unwrap());
    assert_eq!(lib.totals().unwrap(), Totals::default());
    let report = fx.pass(&lib);
    assert_eq!(report.bests.counted, 1);
    assert!(!lib.bests_pending().unwrap());
    assert_eq!(lib.totals().unwrap(), on_time(1));
}

/// From no catch-up pending, a pass indexes the chart a record waits for,
/// and the retry fails to write: the record is left to a catch-up, which
/// counts it.
#[test]
fn a_failed_retry_leaves_a_catch_up_pending() {
    let fx = Fixture::new();
    let record = played(0);
    fx.save(&record, "1-1.tprl");
    let lib = fx.open();
    assert_eq!(fx.pass(&lib).bests.refused.chart_not_in_library, 1);
    assert!(!lib.bests_pending().unwrap());
    fx.chart("a.bms", CHART);
    sql(
        &fx.db(),
        "CREATE TRIGGER fail BEFORE INSERT ON scores BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    );
    let ended = lib
        .scan(std::slice::from_ref(&fx.charts), fx.options())
        .unwrap()
        .finish();
    assert!(
        matches!(ended, Err(library::ScanError::Database(_))),
        "{ended:?}"
    );
    assert!(lib.bests_pending().unwrap());
    sql(&fx.db(), "DROP TRIGGER fail;");
    // The chart is indexed now, so only the catch-up can count it.
    let report = fx.pass(&lib);
    assert_eq!(report.read, 0);
    assert!(report.bests.catch_up);
    assert_eq!(score_of(&lib, &record).unwrap().plays, 1);
    assert!(!lib.bests_pending().unwrap());
}

#[test]
fn missing_chart_is_retried_after_it_is_scanned() {
    let fx = Fixture::new();
    let record = played(0);
    fx.save(&record, "1-1.tprl");
    let lib = fx.open();
    let report = fx.pass(&lib).bests;
    assert_eq!(report.refused.chart_not_in_library, 1);
    assert!(!lib.bests_pending().unwrap());
    assert_eq!(lib.totals().unwrap(), Totals::default());
    // The chart is added: the pass that reads it retries the record
    // waiting for it, with no catch-up pending.
    fx.chart("a.bms", CHART);
    let report = fx.pass(&lib);
    assert_eq!(report.read, 1);
    assert!(!report.bests.catch_up);
    assert_eq!((report.bests.retried, report.bests.counted), (1, 1));
    let waited = score_of(&lib, &record).unwrap();
    assert_eq!((waited.plays, waited.clears), (1, 1));
    assert_eq!(
        waited.best.unwrap().play.body_sha256,
        PlayId::of(String::new(), &record, 0, 0).body_sha256
    );
    assert_eq!(lib.totals().unwrap(), on_time(1));
    // A later pass reading no chart retries nothing.
    let report = fx.pass(&lib).bests;
    assert_eq!((report.retried, report.counted), (0, 0));
    assert_eq!(lib.totals().unwrap(), on_time(1));
}

#[test]
fn score_upsert_failure_rolls_back_both_tables() {
    for (trigger, survives) in [
        // Every upsert fails: the first item's.
        ("", 0),
        // The third item's upsert fails, after two were counted in the
        // same transaction.
        ("WHEN (SELECT count(*) FROM counted) >= 3", 0),
    ] {
        let fx = Fixture::new();
        fx.chart("a.bms", CHART);
        for n in 0..5 {
            fx.save(&played(n * 5), &format!("{n}-1.tprl"));
        }
        let lib = fx.open();
        sql(
            &fx.db(),
            &format!(
                "CREATE TRIGGER fail BEFORE INSERT ON scores {trigger}
                 BEGIN SELECT RAISE(ABORT, 'injected'); END;"
            ),
        );
        let ended = lib
            .scan(std::slice::from_ref(&fx.charts), fx.options())
            .unwrap()
            .finish();
        assert!(
            matches!(ended, Err(library::ScanError::Database(_))),
            "{ended:?}"
        );
        drop(lib);
        let lib = fx.reopen();
        let (counted, scores) = tables(&fx.db());
        assert_eq!((counted.len(), scores.len()), (survives, survives));
        assert_eq!(lib.totals().unwrap(), Totals::default(), "rolled back");
        assert!(lib.bests_pending().unwrap());
        // Without the fault, the next pass counts all of them.
        sql(&fx.db(), "DROP TRIGGER fail;");
        fx.pass(&lib);
        assert_eq!(score_of(&lib, &played(0)).unwrap().plays, 5);
        let t = lib.totals().unwrap();
        assert_eq!(
            (t.plays, t.counts.iter().sum::<u64>(), t.play_us),
            (5, 15, 20_000_000)
        );
    }
}

#[test]
fn a_changed_stamp_reads_the_record_again() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let record = played(0);
    let (_, path) = fx.save(&record, "1-1.tprl");
    let lib = fx.open();
    fx.pass(&lib);
    let again = |lib: &library::Library| {
        lib.request_bests_pass().unwrap();
        fx.pass(lib).bests
    };
    let r = again(&lib);
    assert_eq!((r.skipped_unchanged, r.already), (1, 0));
    // Another modification time: read again, the same play.
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000))
        .unwrap();
    drop(file);
    let r = again(&lib);
    assert_eq!((r.skipped_unchanged, r.already), (0, 1));
    // Its stamp was refreshed: skipped from then on.
    let r = again(&lib);
    assert_eq!((r.skipped_unchanged, r.already), (1, 0));
    // Another size (recompressed): read again, the same play.
    fs::write(&path, compressed(&record, 3)).unwrap();
    let r = again(&lib);
    assert_eq!((r.skipped_unchanged, r.already), (0, 1));
    let r = again(&lib);
    assert_eq!((r.skipped_unchanged, r.already), (1, 0));
    assert_eq!(score_of(&lib, &record).unwrap().plays, 1);
}

#[test]
fn bests_are_listed_by_chart_for_a_preset() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let record = played(0);
    fx.save(&record, "1-1.tprl");
    let lib = fx.open();
    fx.pass(&lib);
    let all = lib
        .bests(&record.preset.sha256, bms_model::LnMode::Ln)
        .unwrap();
    assert_eq!(all.len(), 1);
    assert!(all.contains_key(&record.chart.identity.sha256));
    assert!(
        lib.bests(&[0; 32], bms_model::LnMode::Ln)
            .unwrap()
            .is_empty()
    );
    assert!(
        lib.bests(&record.preset.sha256, bms_model::LnMode::Cn)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_play_counts_under_its_ln_mode() {
    use bms_model::LnMode;
    let fx = Fixture::new();
    let text = format!(
        "#LNMODE 2
{CHART}"
    );
    fx.chart("a.bms", &text);
    let record = common::record_of(&text, 0, common::hits(0));
    assert_eq!(record.ln_mode, LnMode::Cn);
    fx.save(&record, "1-1.tprl");
    let lib = fx.open();
    fx.pass(&lib);
    assert_eq!(lib.charts().unwrap()[0].ln_mode, Some(LnMode::Cn));
    let sha = record.chart.identity.sha256;
    for mode in [LnMode::Ln, LnMode::Hcn] {
        assert!(lib.bests(&record.preset.sha256, mode).unwrap().is_empty());
    }
    let score = lib
        .bests(&record.preset.sha256, LnMode::Cn)
        .unwrap()
        .remove(&sha)
        .unwrap();
    assert_eq!(score.plays, 1);
    assert_eq!(score.best.unwrap().ex, 8);
}

/// A trigger refusing every change of `requested`.
const REFUSE_REQUESTS: &str = "CREATE TRIGGER refuse BEFORE UPDATE ON meta
     WHEN new.requested != old.requested BEGIN SELECT RAISE(ABORT, 'injected'); END;";

#[test]
fn a_request_failing_while_idle_is_held_until_written() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    let record = played(0);
    fx.save(&record, "1-1.tprl");
    sql(&fx.db(), REFUSE_REQUESTS);
    assert!(lib.request_bests_pass().is_err());
    assert!(lib.bests_pending().unwrap());
    // Still unwritable: the phase runs on the held request and keeps it.
    let report = fx.pass(&lib).bests;
    assert!(report.catch_up);
    assert_eq!(report.counted, 1);
    assert!(lib.bests_pending().unwrap());
    // Writable again: the next phase writes it, completes, forgets it.
    sql(&fx.db(), "DROP TRIGGER refuse;");
    assert!(fx.pass(&lib).bests.catch_up);
    assert!(!lib.bests_pending().unwrap());
    assert_eq!(score_of(&lib, &record).unwrap().plays, 1);
}

#[test]
fn a_failure_reading_the_requests_ends_the_pass_pending() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let record = played(0);
    fx.save(&record, "1-1.tprl");
    let lib = fx.open();
    sql(&fx.db(), "ALTER TABLE meta RENAME TO hidden;");
    let ended = lib
        .scan(std::slice::from_ref(&fx.charts), fx.options())
        .unwrap()
        .finish();
    assert!(
        matches!(ended, Err(library::ScanError::Database(_))),
        "{ended:?}"
    );
    sql(&fx.db(), "ALTER TABLE hidden RENAME TO meta;");
    assert!(lib.bests_pending().unwrap());
    assert_eq!(score_of(&lib, &record), None);
    assert_eq!(fx.pass(&lib).bests.counted, 1);
    assert!(!lib.bests_pending().unwrap());
}

/// From no catch-up pending, a pass indexes the chart a record waits for,
/// then cannot read the requests: the record is left to a catch-up.
#[test]
fn a_failure_reading_the_requests_after_a_chart_keeps_its_records_pending() {
    let fx = Fixture::new();
    let record = played(0);
    fx.save(&record, "1-1.tprl");
    let lib = fx.open();
    assert_eq!(fx.pass(&lib).bests.refused.chart_not_in_library, 1);
    assert!(!lib.bests_pending().unwrap());
    fx.chart("a.bms", CHART);
    sql(&fx.db(), "ALTER TABLE meta RENAME TO hidden;");
    let ended = lib
        .scan(std::slice::from_ref(&fx.charts), fx.options())
        .unwrap()
        .finish();
    assert!(
        matches!(ended, Err(library::ScanError::Database(_))),
        "{ended:?}"
    );
    sql(&fx.db(), "ALTER TABLE hidden RENAME TO meta;");
    assert!(lib.bests_pending().unwrap());
    let report = fx.pass(&lib);
    assert_eq!(report.read, 0);
    assert!(report.bests.catch_up);
    assert_eq!(score_of(&lib, &record).unwrap().plays, 1);
    assert!(!lib.bests_pending().unwrap());
}

#[test]
fn a_failure_writing_completion_rolls_back_its_batch() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let record = played(0);
    fx.save(&record, "1-1.tprl");
    let lib = fx.open();
    sql(
        &fx.db(),
        "CREATE TRIGGER refuse BEFORE UPDATE ON meta WHEN new.completed != old.completed
         BEGIN SELECT RAISE(ABORT, 'injected'); END;",
    );
    let ended = lib
        .scan(std::slice::from_ref(&fx.charts), fx.options())
        .unwrap()
        .finish();
    assert!(
        matches!(ended, Err(library::ScanError::Database(_))),
        "{ended:?}"
    );
    // The last batch went with it.
    assert_eq!(tables(&fx.db()), (Vec::new(), Vec::new()));
    assert_eq!(lib.totals().unwrap(), Totals::default());
    assert!(lib.bests_pending().unwrap());
    sql(&fx.db(), "DROP TRIGGER refuse;");
    assert_eq!(fx.pass(&lib).bests.counted, 1);
    assert!(!lib.bests_pending().unwrap());
    assert_eq!(lib.totals().unwrap(), on_time(1));
}

#[test]
fn a_capture_cancelled_before_playback_counts_nothing() {
    // Its one opening, quit before its transport committed, holds the
    // input of a full play; there is no played attempt.
    let mut record = played(0);
    record.start_tuning = None;
    record.status.end = EndStatus::CancelledBeforePlayback(replay::CancelReason::Quit);
    record.status.finalized = bms_model::TimeUs(0);
    assert_eq!(
        library::ineligible(&record, None, true),
        Some(Ineligible::NoPlayedAttempt)
    );
    assert_eq!(Ineligible::NoPlayedAttempt.to_string(), "no played attempt");
    // The rebuild refuses it: no row, so no play counted.
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    fx.save(&record, "1-1.tprl");
    let lib = fx.open();
    let report = fx.pass(&lib);
    assert_eq!(report.bests.refused.no_played_attempt, 1);
    assert_eq!(report.bests.refused.total(), 1);
    assert_eq!(score_of(&lib, &record), None);
    assert_eq!(lib.totals().unwrap(), Totals::default());
}

/// 128 taps on key 1, sixteenths from 2 s: enough misses to fail every
/// gauge of the tapestry preset.
fn dense_chart() -> String {
    let mut text = "#BPM 120
"
    .to_owned();
    for m in 1..=8 {
        text.push_str(&format!(
            "#{m:03}11:{}
",
            "01".repeat(16)
        ));
    }
    text
}

/// Every note of [`dense_chart`] hit on time.
fn dense_hits() -> Vec<eval::PhysicalInputEvent> {
    (1..=8)
        .flat_map(|m| (0..16).map(move |i| (2_000 * m + 125 * i) * MS))
        .flat_map(|t| [key(1, t, 1), key(1, t + 50 * MS, 0)])
        .collect()
}

/// The plays kept are the same whether counted live or rebuilt from the
/// same records listed in another order; a refused record adds nothing to
/// either.
#[test]
fn rebuild_equals_live_in_another_order() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    // Live in the order 3, 2, 1; a catch-up lists 1, 2, 3.
    let plays = [
        ("3-1.tprl", played(30)),
        ("2-1.tprl", played(10)),
        ("1-1.tprl", played(0)),
    ];
    for (name, record) in &plays {
        let (rel, _) = fx.save(record, name);
        fx.live(&lib, &rel, CHART, record);
    }
    let mut refused_play = played(10);
    refused_play.versions.evaluator += 1;
    fx.save(&refused_play, "0-1.tprl");
    let record = &plays[0].1;
    let live = score_of(&lib, record).unwrap();
    lib.request_bests_pass().unwrap();
    fx.pass(&lib);
    assert_eq!(score_of(&lib, record).as_ref(), Some(&live));
    let best = live.best.as_ref().unwrap();
    assert_eq!((live.plays, live.clears), (3, 3));
    assert_eq!((best.ex, best.play.ex, best.max_combo), (6, 6, 3));
    // Of plays with equal EX, the lowest body hash is kept.
    let lowest = plays[1..]
        .iter()
        .map(|(_, r)| PlayId::of(String::new(), r, 0, 0).body_sha256)
        .min()
        .unwrap();
    assert_eq!(best.play.body_sha256, lowest);
    drop(lib);
    sql(&fx.db(), "UPDATE meta SET bests = bests + 1");
    let lib = fx.open();
    fx.pass(&lib);
    assert_eq!(score_of(&lib, record), Some(live));
}

/// Two plays of equal EX with different breakdowns keep the same one,
/// counted live in either order or rebuilt.
#[test]
fn equal_ex_plays_keep_one_breakdown() {
    let early = played(-30);
    let late = played(30);
    let lowest = [&early, &late]
        .map(|r| PlayId::of(String::new(), r, 0, 0).body_sha256)
        .into_iter()
        .min()
        .unwrap();
    let mut kept = Vec::new();
    for order in [[&early, &late], [&late, &early]] {
        let fx = Fixture::new();
        fx.chart("a.bms", CHART);
        let lib = fx.open();
        fx.pass(&lib);
        for (n, record) in order.iter().enumerate() {
            let (rel, _) = fx.save(record, &format!("{n}-1.tprl"));
            fx.live(&lib, &rel, CHART, record);
        }
        let live = score_of(&lib, &early).unwrap();
        drop(lib);
        sql(&fx.db(), "UPDATE meta SET bests = bests + 1");
        let lib = fx.open();
        fx.pass(&lib);
        assert_eq!(score_of(&lib, &early).as_ref(), Some(&live));
        kept.push(live.best.unwrap().play);
    }
    assert_eq!(kept[0], kept[1]);
    assert_eq!(kept[0].body_sha256, lowest);
    // Equal EX, yet different breakdowns: one early, the other late.
    let [e, l] = [&early, &late].map(|r| {
        let fx = Fixture::new();
        fx.chart("a.bms", CHART);
        let (rel, _) = fx.save(r, "1-1.tprl");
        contribution(&fx.records, &rel, CHART, r).best.unwrap().play
    });
    assert_eq!(e.ex, l.ex);
    assert_ne!(e.early, l.early);
}

/// An eligible play whose own lamp is not FAILED is a clear; an eligible
/// failure after it is not.
#[test]
fn clears_count_cleared_plays() {
    let fx = Fixture::new();
    let chart = dense_chart();
    fx.chart("d.bms", &chart);
    let lib = fx.open();
    fx.pass(&lib);
    let cleared = record_of(&chart, 0, dense_hits());
    let (rel, _) = fx.save(&cleared, "1-1.tprl");
    let c = contribution(&fx.records, &rel, &chart, &cleared);
    assert_eq!((c.ineligible, c.clear), (None, true));
    lib.best_writer().unwrap().ingest(&c).unwrap();
    let failure = record_of(&chart, 0, Vec::new());
    let (rel, _) = fx.save(&failure, "2-1.tprl");
    let c = contribution(&fx.records, &rel, &chart, &failure);
    assert_eq!((c.ineligible, c.clear), (None, false));
    lib.best_writer().unwrap().ingest(&c).unwrap();
    let s = score_of(&lib, &failure).unwrap();
    assert_eq!((s.plays, s.clears), (2, 1));
}

/// The ledger counts a play identity once, its recompressed copy at the
/// same path included; the same body under another name counts again,
/// with its clear, and keeps the breakdown.
#[test]
fn the_ledger_dedupes_by_path_and_body() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    let record = played(0);
    let (rel, path) = fx.save(&record, "1-1.tprl");
    fx.live(&lib, &rel, CHART, &record);
    let once = score_of(&lib, &record).unwrap();
    fs::write(&path, compressed(&record, 1)).unwrap();
    lib.request_bests_pass().unwrap();
    fx.pass(&lib);
    assert_eq!(score_of(&lib, &record).as_ref(), Some(&once));
    assert_eq!(lib.totals().unwrap(), on_time(1));
    fs::copy(&path, path.with_file_name("2-2.tprl")).unwrap();
    lib.request_bests_pass().unwrap();
    fx.pass(&lib);
    let twice = score_of(&lib, &record).unwrap();
    assert_eq!((twice.plays, twice.clears), (2, 2));
    assert_eq!(twice.best, once.best);
    // The recompressed copy added nothing, the byte copy one play.
    assert_eq!(lib.totals().unwrap(), on_time(2));
}

/// The `scores` table of bests version 5, as that version created it (its
/// breakdown 88 bytes, practice rounds' sums apart, and no `progress`
/// table beside it).
const SCORES_V5: &str = "CREATE TABLE scores (
    preset_sha256 BLOB NOT NULL,
    ln_mode INTEGER NOT NULL,
    chart_sha256 BLOB NOT NULL,
    plays INTEGER NOT NULL,
    clears INTEGER NOT NULL DEFAULT 0,
    best_ex INTEGER,
    best_bp INTEGER,
    best_combo INTEGER,
    cleared BLOB,
    full_combo INTEGER NOT NULL DEFAULT 0,
    play_sha256 BLOB CHECK (play_sha256 IS NULL OR length(play_sha256) = 32),
    play BLOB CHECK (play IS NULL OR length(play) = 88),
    sum_perfect INTEGER NOT NULL DEFAULT 0 CHECK (sum_perfect >= 0),
    sum_great INTEGER NOT NULL DEFAULT 0 CHECK (sum_great >= 0),
    sum_good INTEGER NOT NULL DEFAULT 0 CHECK (sum_good >= 0),
    sum_bad INTEGER NOT NULL DEFAULT 0 CHECK (sum_bad >= 0),
    sum_poor INTEGER NOT NULL DEFAULT 0 CHECK (sum_poor >= 0),
    sum_play_us INTEGER NOT NULL DEFAULT 0 CHECK (sum_play_us >= 0),
    practice_plays INTEGER NOT NULL DEFAULT 0 CHECK (practice_plays >= 0),
    practice_sum_perfect INTEGER NOT NULL DEFAULT 0 CHECK (practice_sum_perfect >= 0),
    practice_sum_great INTEGER NOT NULL DEFAULT 0 CHECK (practice_sum_great >= 0),
    practice_sum_good INTEGER NOT NULL DEFAULT 0 CHECK (practice_sum_good >= 0),
    practice_sum_bad INTEGER NOT NULL DEFAULT 0 CHECK (practice_sum_bad >= 0),
    practice_sum_poor INTEGER NOT NULL DEFAULT 0 CHECK (practice_sum_poor >= 0),
    practice_sum_play_us INTEGER NOT NULL DEFAULT 0 CHECK (practice_sum_play_us >= 0),
    CHECK ((best_ex IS NULL) = (best_bp IS NULL)
        AND (best_ex IS NULL) = (best_combo IS NULL)
        AND (best_ex IS NULL) = (play_sha256 IS NULL)
        AND (best_ex IS NULL) = (play IS NULL)),
    PRIMARY KEY (preset_sha256, ln_mode, chart_sha256)
) WITHOUT ROWID;";

/// A row valid in [`SCORES_V5`] for `record`'s key: 7 plays, 1 clear, a
/// best EX of 9 from its breakdown, and sums of both kinds.
fn v5_row(record: &PlayRecord) -> String {
    let play = library::Breakdown {
        body_sha256: [5; 32],
        notes: 5,
        ex: 9,
        bp: 1,
        max_combo: 4,
        ..library::Breakdown::default()
    };
    format!(
        "INSERT INTO scores VALUES (x'{}', 1, x'{}', 7, 1, 9, 1, 4, x'03', 1, x'{}', x'{}',
             9, 8, 7, 6, 5, 4000000, 2, 3, 2, 1, 0, 0, 1000000);",
        hex(&record.preset.sha256),
        hex(&record.chart.identity.sha256),
        hex(&play.body_sha256),
        hex(&play.to_bytes()),
    )
}

/// A database of bests version 5, its `scores` in that version's layout
/// with a row and no `progress` table, is opened without reading that row:
/// `scores` and `progress` are created in this version's layout, `counted`
/// and `refused` are cleared and
/// a catch-up is requested, while the charts and the loudness stay and no
/// chart is read again.
#[test]
fn a_bests_5_database_is_recreated_without_reading_it() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let mut lib = fx.open();
    fx.pass(&lib);
    let record = played(0);
    let (rel, _) = fx.save(&record, "1-1.tprl");
    fx.live(&lib, &rel, CHART, &record);
    let current = score_of(&lib, &record).unwrap();
    let mut refused_play = played(0);
    refused_play.versions.evaluator += 1;
    fx.save(&refused_play, "2-1.tprl");
    lib.request_bests_pass().unwrap();
    fx.pass(&lib);
    assert_eq!(refused(&fx.db()).len(), 1);
    let loudness_key = library::LoudnessKey {
        chart_sha256: [1; 32],
        loader_version: 1,
        sounds: [2; 32],
        mixer_version: 1,
        analysis_version: 1,
        rate: 48_000,
    };
    let loudness = library::LoudnessRow {
        integrated: None,
        true_peak: 1.0,
        over_range: false,
    };
    lib.store_loudness(&loudness_key, &loudness).unwrap();
    drop(lib);
    sql(
        &fx.db(),
        &format!(
            "DROP TABLE scores; DROP TABLE progress; {SCORES_V5} {}
             UPDATE meta SET bests = 5;",
            v5_row(&record),
        ),
    );

    let (lib, opened) = library::Library::open(&fx.db()).unwrap();
    assert_eq!(opened, library::Opened::Current);
    let BestsState::Invalidated { old: Some(old) } = lib.bests_state() else {
        panic!("{:?}", lib.bests_state());
    };
    assert_eq!(old.bests, 5);
    assert_eq!(library::BESTS_VERSION, 8);
    // This version's layout, empty; the other bests tables cleared.
    sql(
        &fx.db(),
        "SELECT sum_perfect, sum_great, sum_good, sum_bad, sum_poor, sum_play_us,
             practice_plays, practice_sum_perfect, practice_sum_great, practice_sum_good,
             practice_sum_bad, practice_sum_poor, practice_sum_play_us FROM scores;
         SELECT play_sha256, judgments FROM progress",
    );
    assert_eq!(lib.totals().unwrap(), Totals::default());
    assert_eq!(tables(&fx.db()), (Vec::new(), Vec::new()));
    assert_eq!(refused(&fx.db()), Vec::<String>::new());
    assert!(lib.bests_pending().unwrap());
    assert_eq!(lib.charts().unwrap().len(), 1);
    assert_eq!(lib.loudness(&loudness_key).unwrap(), Some(loudness));
    let report = fx.pass(&lib);
    assert_eq!(report.read, 0);
    assert_eq!(score_of(&lib, &record), Some(current));
    assert_eq!(lib.totals().unwrap(), on_time(1));
}

/// A recreation that fails partway, here at the tuple's write after
/// `scores` was created again, leaves the database as it was: the old
/// layout with its row, the ledgers and the old tuple; the next open
/// recreates it whole.
#[test]
fn an_interrupted_recreation_leaves_the_old_bests() {
    let fx = Fixture::new();
    fx.chart("a.bms", CHART);
    let lib = fx.open();
    fx.pass(&lib);
    let record = played(0);
    let (rel, _) = fx.save(&record, "1-1.tprl");
    fx.live(&lib, &rel, CHART, &record);
    drop(lib);
    sql(
        &fx.db(),
        &format!(
            "DROP TABLE scores; DROP TABLE progress; {SCORES_V5} {}
             UPDATE meta SET bests = 5;
             CREATE TRIGGER fail BEFORE UPDATE ON meta BEGIN SELECT RAISE(ABORT, 'injected'); END;",
            v5_row(&record),
        ),
    );
    assert!(library::Library::open(&fx.db()).is_err());
    let conn = rusqlite::Connection::open(fx.db()).unwrap();
    let old: (i64, i64) = conn
        .query_row("SELECT plays, best_ex FROM scores", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(old, (7, 9));
    assert!(conn.prepare("SELECT judgments FROM progress").is_err());
    let counted: i64 = conn
        .query_row("SELECT count(*) FROM counted", [], |r| r.get(0))
        .unwrap();
    assert_eq!(counted, 1);
    let bests: i64 = conn
        .query_row("SELECT bests FROM meta", [], |r| r.get(0))
        .unwrap();
    assert_eq!(bests, 5);
    conn.execute_batch("DROP TRIGGER fail;").unwrap();
    drop(conn);
    let (lib, _) = library::Library::open(&fx.db()).unwrap();
    assert!(matches!(lib.bests_state(), BestsState::Invalidated { .. }));
    sql(&fx.db(), "SELECT judgments FROM progress");
    assert_eq!(tables(&fx.db()), (Vec::new(), Vec::new()));
}

/// The fixed records of `TOTALS_CHART` the totals are summed over, each
/// with its file name, in listing order. Expected per play (by hand, from
/// the chart's note times, the offsets and the tapestry preset's windows
/// of 20, 45, 100 and 180 ms):
/// - `1-1`, a completed full play: PERFECT 2 (the 0 ms tap and the long
///   note), GREAT 1 (+30), GOOD 1 (+70), BAD 1 (+150); 5.75 s.
/// - `2-1`, under a second preset that counts empty POORs, every note on
///   time and a stray press 400 ms before the first: PERFECT 5, POOR 1
///   (the empty POOR); 5.75 s.
/// - `3-1`, a section round from 1.75 s to 3.75 s: GREAT 3 (+30, -30,
///   +40), POOR 1 (the 3.5 s tap missed); 3.5 s - 1.75 s = 1.75 s.
/// - `4-1`, at 1.5x, every note on time in real time: PERFECT 5; the long
///   note's end at 5.75 s · 2/3, 3 833 333 µs.
/// - `5-1`, ended midway at 3.8 s: PERFECT 1, GOOD 2 (-70, +70), POOR 1
///   (the 3.5 s tap missed, judged at 3.68 s); the long note not reached:
///   3.5 s.
/// - `6-1`, a full play with no hit: POOR 5 (the long note missed at its
///   head counts to its end); 5.75 s. Its survival gauge survives five
///   POORs, so it is a clear, with the first two.
fn totals_records() -> Vec<(&'static str, PlayRecord)> {
    let full = record_of(
        TOTALS_CHART,
        0,
        totals_hits([Some(0), Some(30), Some(70), Some(150)], Some(0)),
    );
    let mut preset = rules::tapestry();
    preset.empty_poor.counted = true;
    let mut other = record_of(TOTALS_CHART, 0, {
        let mut e = totals_hits([Some(0); 4], Some(0));
        e.push(key(1, 1_600 * MS, 1));
        e.push(key(1, 1_650 * MS, 0));
        e.sort_by_key(|e| e.received);
        e
    });
    other.preset = replay::PresetRecord::of(&preset);
    let mut section = record_of(
        TOTALS_CHART,
        0,
        totals_hits([Some(30), Some(-30), Some(40), None], None),
    );
    section = with_section(section, 1_750, 3_750);
    let mut midway = record_of(
        TOTALS_CHART,
        0,
        totals_hits([Some(0), Some(-70), Some(70), None], None),
    );
    midway.status.end = EndStatus::EndedMidway;
    midway.status.finalized = bms_model::TimeUs(3_800 * MS);
    vec![
        ("1-1.tprl", full),
        ("2-1.tprl", other),
        ("3-1.tprl", section),
        ("4-1.tprl", totals_at_speed()),
        ("5-1.tprl", midway),
        ("6-1.tprl", record_of(TOTALS_CHART, 0, Vec::new())),
    ]
}

/// `record` as a section-repeat round from `start_ms` to `end_ms`.
fn with_section(record: PlayRecord, start_ms: i64, end_ms: i64) -> PlayRecord {
    let mut record = section_round(record);
    if let PlayType::SectionRepeat(p) = &mut record.play_type {
        p.start = bms_model::TimeUs(start_ms * MS);
        p.end = bms_model::TimeUs(end_ms * MS);
    }
    record
}

/// `TOTALS_CHART` at 1.5x, every note on time in real time.
fn totals_at_speed() -> PlayRecord {
    let speed = Speed::FASTEST;
    let mut played = record_of(TOTALS_CHART, 0, totals_hits([Some(0); 4], Some(0)));
    played.events = played
        .events
        .into_iter()
        .map(|mut e| {
            e.received = bms_model::TimeUs(e.received.0 * 2 / 3);
            e
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let opts = bms_parser::LoadOptions {
        speed,
        ..bms_parser::LoadOptions::default()
    };
    let chart = bms_parser::load_bms(TOTALS_CHART.as_bytes(), dir.path(), &opts)
        .unwrap()
        .chart;
    played.chart.identity = chart.identity;
    played.speed = speed;
    played
}

/// The totals of the fixed records, by hand (`totals_records`).
const FIXED_TOTALS: Totals = Totals {
    plays: 6,
    clears: 3,
    counts: [13, 4, 3, 1, 8],
    play_us: 5_750_000 + 5_750_000 + 1_750_000 + 3_833_333 + 3_500_000 + 5_750_000,
};

/// The practice part of [`FIXED_TOTALS`]: the section round `3-1` alone.
const FIXED_PRACTICE: Totals = Totals {
    plays: 1,
    clears: 0,
    counts: [0, 3, 0, 0, 1],
    play_us: 1_750_000,
};

/// The normal part of [`FIXED_TOTALS`]: every other record.
const FIXED_NORMAL: Totals = Totals {
    plays: 5,
    clears: 3,
    counts: [13, 1, 3, 1, 7],
    play_us: 5_750_000 + 5_750_000 + 3_833_333 + 3_500_000 + 5_750_000,
};

/// Every counted play adds its PERFECT to POOR counts and its play time to
/// the totals, eligible or not (a section round, a play at another speed,
/// one ended midway, one with no hit), under every preset; the plays and
/// clears are the per-key counts' sums. The time is summed in µs: whole
/// seconds per play would give 22 s, not 26.33 s.
#[test]
fn totals_sum_a_fixed_set_of_records() {
    let fx = Fixture::new();
    fx.chart("t.bms", TOTALS_CHART);
    let lib = fx.open();
    fx.pass(&lib);
    assert_eq!(lib.totals().unwrap(), Totals::default());
    let records = totals_records();
    for (name, record) in &records {
        let (rel, _) = fx.save(record, name);
        assert!(
            matches!(
                fx.live(&lib, &rel, TOTALS_CHART, record),
                Ingested::Counted { .. }
            ),
            "{name}"
        );
    }
    let totals = lib.totals().unwrap();
    assert_eq!(totals, FIXED_TOTALS);
    assert_eq!(totals.play_us, 26_333_333);
    // Kept per kind: the section round apart from the other five plays.
    let parts = lib.totals_by_kind().unwrap();
    assert_eq!(
        (parts.normal, parts.practice),
        (FIXED_NORMAL, FIXED_PRACTICE)
    );
    assert_eq!(parts.sum(), FIXED_TOTALS);
    // The writer's connection reads the same.
    assert_eq!(lib.best_writer().unwrap().totals().unwrap(), FIXED_TOTALS);
    // Number 30 is the sum of every key's plays, 31 of the clears: the
    // tapestry preset's key holds five plays, the second preset's one.
    let keys = [&records[0].1, &records[1].1].map(|r| score_of(&lib, r).unwrap());
    assert_eq!(
        keys.each_ref().map(|s| (s.plays, s.clears)),
        [(5, 2), (1, 1)]
    );
    assert_eq!(keys.iter().map(|s| s.plays).sum::<u64>(), totals.plays);
    assert_eq!(keys.iter().map(|s| s.clears).sum::<u64>(), totals.clears);
}

/// Rebuilt from the same records in another order, by a catch-up and by a
/// recreation of the bests, the totals equal those counted live, each kind
/// of play's part included (the section round in the practice part).
#[test]
fn rebuilt_totals_equal_live_totals() {
    let fx = Fixture::new();
    fx.chart("t.bms", TOTALS_CHART);
    let lib = fx.open();
    fx.pass(&lib);
    // Live in reverse listing order; a catch-up lists them in order.
    for (name, record) in totals_records().iter().rev() {
        let (rel, _) = fx.save(record, name);
        fx.live(&lib, &rel, TOTALS_CHART, record);
    }
    let live = lib.totals_by_kind().unwrap();
    assert_eq!((live.normal, live.practice), (FIXED_NORMAL, FIXED_PRACTICE));
    assert_eq!(lib.totals().unwrap(), FIXED_TOTALS);
    lib.request_bests_pass().unwrap();
    fx.pass(&lib);
    assert_eq!(lib.totals_by_kind().unwrap(), live);
    drop(lib);
    sql(&fx.db(), "UPDATE meta SET bests = bests + 1");
    let lib = fx.open();
    assert_eq!(lib.totals().unwrap(), Totals::default(), "recreated empty");
    let report = fx.pass(&lib);
    assert_eq!(report.bests.counted, 6);
    assert_eq!(lib.totals_by_kind().unwrap(), live);
    assert_eq!(lib.totals().unwrap(), FIXED_TOTALS);
}
