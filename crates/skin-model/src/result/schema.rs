//! The result screen's schema: the fields and built-in timers a result
//! skin reads, each at a fixed slot, filled from the result view
//! (docs/stage3.md §3, the Result profile).
//!
//! A value is shown, hidden or unavailable. A hidden value is known and
//! has nothing to draw: its field holds `i32::MIN`, which every expression
//! reads as that integer and a number does not draw. An unavailable value
//! has its group's validity field false, which a front end joins into the
//! visibility of each element that reads it.

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

use crate::JUDGE_CLASS_MAX;
use crate::play::schema::{FPS_MAX, LANE_OPTION_MAX, YEAR_MAX};
use crate::schema::{Export, Field, FieldTy, Schema, TimerDef};

/// The largest magnitude a shown value reads: one inside `i32::MIN` and
/// `i32::MAX`, which a number reserves.
pub const VALUE_MAX: i32 = i32::MAX - 1;
/// What a hidden value reads.
pub const HIDDEN: i32 = i32::MIN;
/// The largest clear type: the source's index of a MAX clear.
pub const CLEAR_MAX: i32 = 10;
/// The largest grade: AAA.
pub const GRADE_MAX: i32 = 7;
pub const LANE_SOURCE_MAX: i32 = 7;
pub const SLOT_EMPTY: i32 = 0;
pub const SLOT_HELD: i32 = 1;
pub const SLOT_SAVED: i32 = 2;

const T: Export = Export::TapestryOnly;

const fn flag(name: &'static str) -> Field {
    Field {
        name,
        ty: FieldTy::Bool,
        export: T,
    }
}

const fn int(name: &'static str, lo: i32, hi: i32) -> Field {
    Field {
        name,
        ty: FieldTy::Int { lo, hi },
        export: T,
    }
}

const fn value(name: &'static str) -> Field {
    int(name, 0, VALUE_MAX)
}

const fn signed(name: &'static str) -> Field {
    int(name, -VALUE_MAX, VALUE_MAX)
}

/// A value that may be hidden: its range includes [`HIDDEN`].
const fn hideable(name: &'static str) -> Field {
    int(name, HIDDEN, VALUE_MAX)
}

const fn timer(name: &'static str) -> TimerDef {
    TimerDef { name, export: T }
}

/// The result screen's state: the viewed result, its timing statistics and
/// its best before this play, from the result view; the chart's facts; and
/// timers from the screen's lifetime.
pub static RESULT: Schema = Schema {
    fields: &[
        flag("result.valid"),
        value("ex_score"),
        value("max_combo"),
        value("result.bp"),
        value("chart.notes"),
        value("count.perfect"),
        value("count.great"),
        value("count.good"),
        value("count.bad"),
        value("count.poor"),
        value("count.empty_poor"),
        value("count.fast"),
        value("count.slow"),
        value("count.early.perfect"),
        value("count.late.perfect"),
        value("count.early.great"),
        value("count.late.great"),
        value("count.early.good"),
        value("count.late.good"),
        value("count.early.bad"),
        value("count.late.bad"),
        value("count.early.poor"),
        value("count.late.poor"),
        value("count.early.empty_poor"),
        value("count.late.empty_poor"),
        int("gauge", 0, 1_000),
        flag("result.rate_valid"),
        value("rate.current_bp"),
        int("result.grade", 0, GRADE_MAX),
        value("result.next_rank"),
        int("result.clear", 0, CLEAR_MAX),
        flag("result.cleared"),
        flag("timing.valid"),
        signed("timing.mean_x100"),
        value("timing.sd_x100"),
        flag("best.known"),
        value("best.ex"),
        signed("best.ex_diff"),
        hideable("best.bp"),
        hideable("best.bp_diff"),
        int("best.clear", 0, CLEAR_MAX),
        flag("best.ex_updated"),
        flag("best.bp_updated"),
        flag("best.rate_valid"),
        value("best.rate_bp"),
        int("best.grade", 0, GRADE_MAX),
        flag("best.rate_updated"),
        signed("chart.level"),
        flag("chart.level_valid"),
        value("chart.total"),
        flag("chart.total_valid"),
        value("chart.bpm_min_x100"),
        value("chart.bpm_max_x100"),
        flag("chart.bpm_changes"),
        flag("chart.bpm_valid"),
        int("chart.difficulty", 0, 5),
        value("chart.length_ms"),
        flag("chart.length_valid"),
        flag("chart.notes_valid"),
        flag("duration.valid"),
        value("duration_10us"),
        int("chart.judge_class", 0, JUDGE_CLASS_MAX),
        flag("chart.judge_class_valid"),
        flag("chart.stagefile"),
        flag("chart.backbmp"),
        int("app.fps", 0, FPS_MAX),
        int("clock.year", 0, YEAR_MAX),
        int("clock.month", 0, 12),
        int("clock.day", 0, 31),
        int("clock.hour", 0, 23),
        int("clock.minute", 0, 59),
        int("clock.second", 0, 59),
        int("app.uptime_h", 0, i32::MAX),
        int("app.uptime_m", 0, 59),
        int("app.uptime_s", 0, 59),
        hideable("best.max_combo"),
        hideable("best.max_combo_diff"),
        value("player.time_h"),
        int("player.time_m", 0, 59),
        int("player.time_s", 0, 59),
        value("player.plays"),
        value("player.clears"),
        value("player.fails"),
        value("player.count.perfect"),
        value("player.count.great"),
        value("player.count.good"),
        value("player.count.bad"),
        value("player.count.poor"),
        value("player.notes"),
        value("target.ex"),
        value("target.rate_bp"),
        int("lane_option", 0, LANE_OPTION_MAX),
        int("lane_source.1", 0, LANE_SOURCE_MAX),
        int("lane_source.2", 0, LANE_SOURCE_MAX),
        int("lane_source.3", 0, LANE_SOURCE_MAX),
        int("lane_source.4", 0, LANE_SOURCE_MAX),
        int("lane_source.5", 0, LANE_SOURCE_MAX),
        int("lane_source.6", 0, LANE_SOURCE_MAX),
        int("lane_source.7", 0, LANE_SOURCE_MAX),
        int("replay.slot.1", 0, SLOT_SAVED),
        int("replay.slot.2", 0, SLOT_SAVED),
        int("replay.slot.3", 0, SLOT_SAVED),
        int("replay.slot.4", 0, SLOT_SAVED),
    ],
    timers: &[timer("screen"), timer("fadeout")],
    enums: &[],
};

/// The field slots of [`RESULT`].
pub mod field {
    crate::slot::slots! {
        field(super::RESULT.fields);
        /// Whether the view's result is known: false while the view is
        /// unavailable.
        RESULT_VALID = "result.valid",
        /// The EX score.
        EX_SCORE = "ex_score",
        MAX_COMBO = "max_combo",
        /// The BP.
        RESULT_BP = "result.bp",
        /// The chart's judged notes of the draw played, under
        /// [`CHART_NOTES_VALID`].
        CHART_NOTES = "chart.notes",
        /// Each grade's judgments, PERFECT to POOR, then the empty POORs.
        COUNT_PERFECT = "count.perfect",
        COUNT_GREAT = "count.great",
        COUNT_GOOD = "count.good",
        COUNT_BAD = "count.bad",
        COUNT_POOR = "count.poor",
        COUNT_EMPTY_POOR = "count.empty_poor",
        /// FAST and SLOW, as play's.
        COUNT_FAST = "count.fast",
        COUNT_SLOW = "count.slow",
        /// Each kind's early and late judgments in pairs, PERFECT to POOR, then
        /// the empty POORs', as play's.
        COUNT_EARLY_PERFECT = "count.early.perfect",
        COUNT_LATE_EMPTY_POOR = "count.late.empty_poor",
        /// The emphasized gauge's end value, in ‰.
        GAUGE = "gauge",
        /// Whether the rate and grade are known: a largest EX score above 0.
        RESULT_RATE_VALID = "result.rate_valid",
        /// `⌊10 000 · ex / max_ex⌋`.
        RATE_CURRENT_BP = "rate.current_bp",
        /// The grade, 0 (F) to 7 (AAA).
        RESULT_GRADE = "result.grade",
        /// The EX score to the next grade, or to the largest at the top grade.
        RESULT_NEXT_RANK = "result.next_rank",
        /// The clear type, the source's index ([`LampKey::clear_type`](crate::LampKey::clear_type)).
        RESULT_CLEAR = "result.clear",
        /// Whether the view cleared: its lamp is not failed (options 90 and 91).
        RESULT_CLEARED = "result.cleared",
        /// Whether the timing statistics are known: one sample or more.
        TIMING_VALID = "timing.valid",
        /// The mean deviation in hundredths of a ms, truncated toward 0, early
        /// positive.
        TIMING_MEAN_X100 = "timing.mean_x100",
        /// The population standard deviation in hundredths of a ms, rounded
        /// down.
        TIMING_SD_X100 = "timing.sd_x100",
        /// Whether the best before this play is known, an empty one included.
        BEST_KNOWN = "best.known",
        /// Its EX score.
        BEST_EX = "best.ex",
        /// The EX score minus it.
        BEST_EX_DIFF = "best.ex_diff",
        /// Its BP; [`HIDDEN`](super::HIDDEN) when it has none.
        BEST_BP = "best.bp",
        /// The BP minus it; hidden as `best.bp`.
        BEST_BP_DIFF = "best.bp_diff",
        /// Its clear type.
        BEST_CLEAR = "best.clear",
        /// Whether the EX score beat it, and the BP.
        BEST_EX_UPDATED = "best.ex_updated",
        BEST_BP_UPDATED = "best.bp_updated",
        /// Whether its rate is known: not for a chart that draws.
        BEST_RATE_VALID = "best.rate_valid",
        /// Its rate, grade, and whether the rate beat it.
        BEST_RATE_BP = "best.rate_bp",
        BEST_GRADE = "best.grade",
        BEST_RATE_UPDATED = "best.rate_updated",
        /// The chart's play level and gauge total, each with its validity.
        CHART_LEVEL = "chart.level",
        CHART_LEVEL_VALID = "chart.level_valid",
        CHART_TOTAL = "chart.total",
        CHART_TOTAL_VALID = "chart.total_valid",
        /// Its lowest and highest tempos in floored hundredths of a BPM,
        /// whether they differ, and whether they are known.
        CHART_BPM_MIN_X100 = "chart.bpm_min_x100",
        CHART_BPM_MAX_X100 = "chart.bpm_max_x100",
        CHART_BPM_CHANGES = "chart.bpm_changes",
        CHART_BPM_VALID = "chart.bpm_valid",
        /// Its `#DIFFICULTY` from 1 to 5, 0 for any other or none.
        CHART_DIFFICULTY = "chart.difficulty",
        /// Its length in whole ms, and whether it is known.
        CHART_LENGTH_MS = "chart.length_ms",
        CHART_LENGTH_VALID = "chart.length_valid",
        /// Whether [`CHART_NOTES`] is known.
        CHART_NOTES_VALID = "chart.notes_valid",
        /// Whether the mean absolute duration is known: the result has notes.
        DURATION_VALID = "duration.valid",
        /// The mean absolute duration in units of 10 µs, rounded down, the
        /// source's penalized mean: its whole ms and their hundredths are
        /// exact within the field's bound for every duration a `u32` of µs
        /// holds, where µs themselves would pass it past about 35 minutes.
        DURATION_10US = "duration_10us",
        /// The chart's judgment class, 0 the hardest to 4 the easiest, as
        /// play's `chart.judge_class`; 0 while unknown.
        CHART_JUDGE_CLASS = "chart.judge_class",
        /// Whether [`CHART_JUDGE_CLASS`] is known: the chart's rank is in a
        /// class.
        CHART_JUDGE_CLASS_VALID = "chart.judge_class_valid",
        /// Whether the chart's stage file and back image are images, as the
        /// attempt resolved them before any result import (options 190, 191,
        /// 194 and 195).
        CHART_STAGEFILE = "chart.stagefile",
        CHART_BACKBMP = "chart.backbmp",
        /// The application's readouts of the frame
        /// ([`ResultFrame::app`](crate::ResultFrame::app)), as play's and
        /// selection's fields of the same names: the frames presented in the
        /// last second, the local year, month (1 to 12), day, 24-hour hour,
        /// minute and second, then the uptime's whole hours (unwrapped), its
        /// minutes within the hour and its seconds within the minute. Filled
        /// per frame, never from the view: a view's fields leave them 0.
        APP_FPS = "app.fps",
        CLOCK_YEAR = "clock.year",
        CLOCK_SECOND = "clock.second",
        APP_UPTIME_H = "app.uptime_h",
        APP_UPTIME_S = "app.uptime_s",
        /// The best's max combo, of any counted play, and the view's max combo
        /// minus it; each [`HIDDEN`](super::HIDDEN) while no play counts for
        /// the best.
        BEST_MAX_COMBO = "best.max_combo",
        BEST_MAX_COMBO_DIFF = "best.max_combo_diff",
        /// The player's totals over every counted play
        /// ([`PlayerTotals`](crate::PlayerTotals)), on every view and status, this play included once it was counted, 0
        /// when they cannot be read: their play
        /// time's whole hours, minutes and seconds, each split from the full
        /// total; the plays, the clears and the plays less them; the PERFECT
        /// to POOR totals; and PERFECT to BAD. Each saturates at
        /// [`VALUE_MAX`](super::VALUE_MAX).
        PLAYER_TIME_H = "player.time_h",
        PLAYER_TIME_M = "player.time_m",
        PLAYER_TIME_S = "player.time_s",
        PLAYER_PLAYS = "player.plays",
        PLAYER_CLEARS = "player.clears",
        PLAYER_FAILS = "player.fails",
        PLAYER_COUNT_PERFECT = "player.count.perfect",
        PLAYER_COUNT_POOR = "player.count.poor",
        PLAYER_NOTES = "player.notes",
        /// The play's target EX score
        /// ([`ResultChart::target`](crate::ResultChart::target)), under every
        /// status, and its rate over the view's judged notes in basis points,
        /// `⌊10 000 · T / 2n⌋`, 0 at `n = 0`, as play's `target.rate_bp`;
        /// the rate is filled only while [`CHART_NOTES_VALID`].
        TARGET_EX = "target.ex",
        TARGET_RATE_BP = "target.rate_bp",
        /// The lane option the play was arranged by
        /// ([`ResultChart::lane_option`](crate::ResultChart::lane_option)),
        /// numbered as play's `lane_option`, under every status.
        LANE_OPTION = "lane_option",
        LANE_SOURCE_1 = "lane_source.1",
        LANE_SOURCE_7 = "lane_source.7",
        REPLAY_SLOT_1 = "replay.slot.1",
        REPLAY_SLOT_4 = "replay.slot.4",
    }

    /// The number of fields.
    pub const COUNT: usize = super::RESULT.fields.len();
}

/// The built-in timer slots of [`RESULT`]; `when` timers follow from
/// [`BUILTIN`](timer::BUILTIN).
pub mod timer {
    crate::slot::slots! {
        timer(super::RESULT.timers);
        /// The screen's entry.
        SCREEN = "screen",
        /// The fade-out's start; off until it starts.
        FADEOUT = "fadeout",
    }

    /// The number of built-in timers.
    pub const BUILTIN: u16 = crate::slot::timer_count(super::RESULT.timers);
}

#[cfg(test)]
mod tests {
    use super::{RESULT, field, timer};

    #[test]
    fn the_result_schema_is_sound_and_its_slots_match() {
        RESULT.check().unwrap();
        assert_eq!(RESULT.fields.len(), field::COUNT);
        assert_eq!(RESULT.timers.len(), usize::from(timer::BUILTIN));
        let names: Vec<&str> = RESULT.fields.iter().map(|f| f.name).collect();
        for (slot, name) in [
            (field::RESULT_VALID, "result.valid"),
            (field::EX_SCORE, "ex_score"),
            (field::CHART_NOTES, "chart.notes"),
            (field::CHART_NOTES_VALID, "chart.notes_valid"),
            (field::COUNT_EMPTY_POOR, "count.empty_poor"),
            (field::COUNT_SLOW, "count.slow"),
            (field::COUNT_EARLY_PERFECT, "count.early.perfect"),
            (field::COUNT_LATE_EMPTY_POOR, "count.late.empty_poor"),
            (field::GAUGE, "gauge"),
            (field::RATE_CURRENT_BP, "rate.current_bp"),
            (field::RESULT_CLEARED, "result.cleared"),
            (field::TIMING_SD_X100, "timing.sd_x100"),
            (field::BEST_KNOWN, "best.known"),
            (field::BEST_BP_DIFF, "best.bp_diff"),
            (field::BEST_RATE_UPDATED, "best.rate_updated"),
            (field::CHART_LEVEL, "chart.level"),
            (field::CHART_BPM_VALID, "chart.bpm_valid"),
            (field::CHART_LENGTH_VALID, "chart.length_valid"),
            (field::DURATION_VALID, "duration.valid"),
            (field::DURATION_10US, "duration_10us"),
            (field::CHART_JUDGE_CLASS, "chart.judge_class"),
            (field::CHART_JUDGE_CLASS_VALID, "chart.judge_class_valid"),
            (field::CHART_STAGEFILE, "chart.stagefile"),
            (field::CHART_BACKBMP, "chart.backbmp"),
            (field::APP_FPS, "app.fps"),
            (field::CLOCK_YEAR, "clock.year"),
            (field::CLOCK_SECOND, "clock.second"),
            (field::APP_UPTIME_H, "app.uptime_h"),
            (field::APP_UPTIME_S, "app.uptime_s"),
            (field::BEST_MAX_COMBO, "best.max_combo"),
            (field::BEST_MAX_COMBO_DIFF, "best.max_combo_diff"),
            (field::PLAYER_TIME_H, "player.time_h"),
            (field::PLAYER_TIME_M, "player.time_m"),
            (field::PLAYER_TIME_S, "player.time_s"),
            (field::PLAYER_PLAYS, "player.plays"),
            (field::PLAYER_CLEARS, "player.clears"),
            (field::PLAYER_FAILS, "player.fails"),
            (field::PLAYER_COUNT_PERFECT, "player.count.perfect"),
            (field::PLAYER_COUNT_POOR, "player.count.poor"),
            (field::PLAYER_NOTES, "player.notes"),
            (field::TARGET_EX, "target.ex"),
            (field::TARGET_RATE_BP, "target.rate_bp"),
            (field::LANE_OPTION, "lane_option"),
            (field::LANE_SOURCE_1, "lane_source.1"),
            (field::LANE_SOURCE_7, "lane_source.7"),
        ] {
            assert_eq!(names[usize::from(slot)], name);
        }
        assert_eq!(RESULT.timers[usize::from(timer::FADEOUT)].name, "fadeout");
        // The application's readouts read as play's fields of the same
        // names, with the same ranges.
        for f in RESULT
            .fields
            .get(usize::from(field::APP_FPS)..=usize::from(field::APP_UPTIME_S))
            .unwrap()
        {
            let (_, play) = crate::PLAY.field(f.name).unwrap();
            assert_eq!(f.ty, play.ty, "{}", f.name);
        }
    }
}
