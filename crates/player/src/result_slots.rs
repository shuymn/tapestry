use game::PlayReport;

use crate::end_screen;

/// A result's replay slots (design.md "Replay Slots"): their states, and
/// the chart a save goes to while the play may be kept.
#[derive(Clone, Debug, Default)]
pub struct ResultSlots {
    pub line: end_screen::Kept,
    pub savable: Option<[u8; 32]>,
}

impl ResultSlots {
    pub fn of(
        report: &PlayReport,
        store: &game::ReplaySlots,
        autoplay: bool,
        playback: bool,
    ) -> Self {
        let Some(record) = report.record.as_ref() else {
            return Self {
                line: end_screen::Kept {
                    autoplay,
                    playback,
                    ..end_screen::Kept::default()
                },
                savable: None,
            };
        };
        let chart = record.chart.identity.sha256;
        let verified = replay::verify::check_record(record)
            .ok()
            .zip(
                report
                    .result
                    .as_ref()
                    .and_then(|r| r.evaluation.as_ref().ok()),
            )
            .map(|(_, e)| library::Verified {
                completed: e.completed,
            });
        let saved = matches!(report.saved, Some(Ok(_)));
        let savable =
            !autoplay && !playback && library::counts_for_best(record, verified.as_ref(), saved);
        Self {
            line: end_screen::Kept {
                autoplay,
                states: store.states(&chart),
                savable,
                playback,
                notice: None,
            },
            savable: savable.then_some(chart),
        }
    }

    pub fn save(
        &mut self,
        store: &game::ReplaySlots,
        slot: game::ReplaySlot,
        report: &PlayReport,
    ) -> bool {
        let Some(chart) = self.savable else {
            return false;
        };
        let written = report
            .saved
            .as_ref()
            .and_then(|s| s.as_ref().ok())
            .ok_or_else(|| ("the play was not saved".to_owned(), String::new()))
            .and_then(|r| {
                read_record_file(&r.path)
                    .map_err(|e| ("the record cannot be read".to_owned(), e.to_string()))
            })
            .and_then(|bytes| {
                store.save(&chart, slot, &bytes).map_err(|e| {
                    (
                        end_screen::slot_error_text(&e).to_owned(),
                        game::Chain(&e).to_string(),
                    )
                })
            });
        match written {
            Ok(()) => {
                if let Some(s) = self.line.states.get_mut(slot.index()) {
                    *s = game::SlotState::Saved;
                }
                self.line.notice = None;
                let line = format!("replay: saved to slot {}", slot.number());
                println!("{line}");
                log::info!("{line}");
            }
            Err((shown, cause)) => {
                let line = format!("replay: slot {} was not saved: {shown}", slot.number());
                let line = if cause.is_empty() {
                    line
                } else {
                    format!("{line}: {cause}")
                };
                eprintln!("{line}");
                log::warn!("{line}");
                self.line.notice = Some(format!("SLOT {} NOT SAVED: {shown}", slot.number()));
            }
        }
        true
    }

    pub fn shown(&self) -> [i32; 4] {
        self.line.states.map(|s| match s {
            game::SlotState::Empty => skin_model::SLOT_EMPTY,
            game::SlotState::Held => skin_model::SLOT_HELD,
            game::SlotState::Saved => skin_model::SLOT_SAVED,
        })
    }
}

fn read_record_file(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let limit = replay::DecodeLimits::STANDARD.max_compressed;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(std::io::Error::other(format!(
            "the record is larger than {limit} bytes"
        )));
    }
    Ok(bytes)
}

#[cfg(test)]
mod slot_tests {
    use super::ResultSlots;
    use game::{ReplaySlot, ReplaySlots, SlotState};

    const CHART: [u8; 32] = [0x5a; 32];

    fn store(dir: &std::path::Path) -> ReplaySlots {
        ReplaySlots::new(dir.join("replays"), crate::sound_sets_disk::link_count)
    }

    fn saved_report(dir: &std::path::Path) -> (game::PlayReport, Vec<u8>) {
        let mut report = crate::end_screen::tests::report(rules::tapestry());
        let record = report.record.as_mut().unwrap();
        record.chart.identity.sha256 = CHART;
        record.chart.identity.loader_version = bms_parser::LOADER_VERSION;
        record.status.end = replay::EndStatus::PlayedToEnd;
        let bytes = replay::encode(record);
        let path = dir.join("records").join("play.tprl");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        report.saved = Some(Ok(game::RecordRef { path }));
        (report, bytes)
    }

    #[test]
    fn only_a_play_that_may_set_a_best_is_savable() {
        let dir = tempfile::tempdir().unwrap();
        let slots = store(dir.path());
        let (report, _) = saved_report(dir.path());
        assert_eq!(
            ResultSlots::of(&report, &slots, false, false).savable,
            Some(CHART)
        );
        let autoplay = ResultSlots::of(&report, &slots, true, false);
        assert_eq!(autoplay.savable, None);
        assert!(!autoplay.line.savable && !autoplay.line.playback);
        let playback = ResultSlots::of(&report, &slots, false, true);
        assert_eq!(playback.savable, None);
        assert!(playback.line.playback);
        let mut unsaved = report.clone();
        unsaved.saved = None;
        assert_eq!(
            ResultSlots::of(&unsaved, &slots, false, false).savable,
            None
        );
        let mut midway = report;
        midway.record.as_mut().unwrap().status.end = replay::EndStatus::EndedMidway;
        assert_eq!(ResultSlots::of(&midway, &slots, false, false).savable, None);
    }

    #[test]
    fn a_save_copies_the_record_into_its_slot() {
        let dir = tempfile::tempdir().unwrap();
        let slots = store(dir.path());
        let (report, bytes) = saved_report(dir.path());
        let [_, two, three, _] = ReplaySlot::ALL;
        slots.save(&CHART, three, b"older").unwrap();
        let mut result = ResultSlots::of(&report, &slots, false, false);
        assert_eq!(
            result.shown(),
            [
                skin_model::SLOT_EMPTY,
                skin_model::SLOT_EMPTY,
                skin_model::SLOT_HELD,
                skin_model::SLOT_EMPTY
            ]
        );
        assert!(result.save(&slots, two, &report));
        assert_eq!(std::fs::read(slots.path(&CHART, two)).unwrap(), bytes);
        assert_eq!(result.line.states[1], SlotState::Saved);
        assert_eq!(result.shown()[1], skin_model::SLOT_SAVED);
        assert_eq!(result.line.notice, None);

        for (autoplay, playback) in [(true, false), (false, true)] {
            let mut refused = ResultSlots::of(&report, &slots, autoplay, playback);
            assert!(!refused.save(&slots, ReplaySlot::ALL[0], &report));
            assert!(!slots.path(&CHART, ReplaySlot::ALL[0]).exists());
        }
    }

    #[test]
    fn a_failed_save_says_so_without_a_path() {
        let dir = tempfile::tempdir().unwrap();
        let slots = store(dir.path());
        let (report, _) = saved_report(dir.path());
        let mut result = ResultSlots::of(&report, &slots, false, false);
        let one = ReplaySlot::ALL[0];
        std::fs::create_dir_all(slots.path(&CHART, one)).unwrap();
        assert!(result.save(&slots, one, &report));
        let notice = result.line.notice.clone().unwrap();
        assert_eq!(notice, "SLOT 1 NOT SAVED: not a regular file");
        assert_eq!(result.line.states[0], SlotState::Empty);
    }
}
