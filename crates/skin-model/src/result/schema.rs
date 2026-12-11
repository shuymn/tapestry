#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

use crate::JUDGE_CLASS_MAX;
use crate::play::schema::{FPS_MAX, LANE_OPTION_MAX, YEAR_MAX};
use crate::schema::{Export, Field, FieldTy, Schema, TimerDef};

pub const VALUE_MAX: i32 = i32::MAX - 1;
pub const HIDDEN: i32 = i32::MIN;
pub const CLEAR_MAX: i32 = 10;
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

const fn hideable(name: &'static str) -> Field {
    int(name, HIDDEN, VALUE_MAX)
}

const fn timer(name: &'static str) -> TimerDef {
    TimerDef { name, export: T }
}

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

crate::slot::slots! {
    pub mod field(super::RESULT.fields) {
        RESULT_VALID = "result.valid",
        EX_SCORE = "ex_score",
        MAX_COMBO = "max_combo",
        RESULT_BP = "result.bp",
        CHART_NOTES = "chart.notes",
        COUNT_PERFECT = "count.perfect",
        COUNT_GREAT = "count.great",
        COUNT_GOOD = "count.good",
        COUNT_BAD = "count.bad",
        COUNT_POOR = "count.poor",
        COUNT_EMPTY_POOR = "count.empty_poor",
        COUNT_FAST = "count.fast",
        COUNT_SLOW = "count.slow",
        COUNT_EARLY_PERFECT = "count.early.perfect",
        COUNT_LATE_EMPTY_POOR = "count.late.empty_poor",
        GAUGE = "gauge",
        RESULT_RATE_VALID = "result.rate_valid",
        RATE_CURRENT_BP = "rate.current_bp",
        RESULT_GRADE = "result.grade",
        RESULT_NEXT_RANK = "result.next_rank",
        RESULT_CLEAR = "result.clear",
        RESULT_CLEARED = "result.cleared",
        TIMING_VALID = "timing.valid",
        TIMING_MEAN_X100 = "timing.mean_x100",
        TIMING_SD_X100 = "timing.sd_x100",
        BEST_KNOWN = "best.known",
        BEST_EX = "best.ex",
        BEST_EX_DIFF = "best.ex_diff",
        BEST_BP = "best.bp",
        BEST_BP_DIFF = "best.bp_diff",
        BEST_CLEAR = "best.clear",
        BEST_EX_UPDATED = "best.ex_updated",
        BEST_BP_UPDATED = "best.bp_updated",
        BEST_RATE_VALID = "best.rate_valid",
        BEST_RATE_BP = "best.rate_bp",
        BEST_GRADE = "best.grade",
        BEST_RATE_UPDATED = "best.rate_updated",
        CHART_LEVEL = "chart.level",
        CHART_LEVEL_VALID = "chart.level_valid",
        CHART_TOTAL = "chart.total",
        CHART_TOTAL_VALID = "chart.total_valid",
        CHART_BPM_MIN_X100 = "chart.bpm_min_x100",
        CHART_BPM_MAX_X100 = "chart.bpm_max_x100",
        CHART_BPM_CHANGES = "chart.bpm_changes",
        CHART_BPM_VALID = "chart.bpm_valid",
        CHART_DIFFICULTY = "chart.difficulty",
        CHART_LENGTH_MS = "chart.length_ms",
        CHART_LENGTH_VALID = "chart.length_valid",
        CHART_NOTES_VALID = "chart.notes_valid",
        DURATION_VALID = "duration.valid",
        DURATION_10US = "duration_10us",
        CHART_JUDGE_CLASS = "chart.judge_class",
        CHART_JUDGE_CLASS_VALID = "chart.judge_class_valid",
        CHART_STAGEFILE = "chart.stagefile",
        CHART_BACKBMP = "chart.backbmp",
        APP_FPS = "app.fps",
        CLOCK_YEAR = "clock.year",
        CLOCK_SECOND = "clock.second",
        APP_UPTIME_H = "app.uptime_h",
        APP_UPTIME_S = "app.uptime_s",
        BEST_MAX_COMBO = "best.max_combo",
        BEST_MAX_COMBO_DIFF = "best.max_combo_diff",
        PLAYER_TIME_H = "player.time_h",
        PLAYER_TIME_M = "player.time_m",
        PLAYER_TIME_S = "player.time_s",
        PLAYER_PLAYS = "player.plays",
        PLAYER_CLEARS = "player.clears",
        PLAYER_FAILS = "player.fails",
        PLAYER_COUNT_PERFECT = "player.count.perfect",
        PLAYER_COUNT_POOR = "player.count.poor",
        PLAYER_NOTES = "player.notes",
        TARGET_EX = "target.ex",
        TARGET_RATE_BP = "target.rate_bp",
        LANE_OPTION = "lane_option",
        LANE_SOURCE_1 = "lane_source.1",
        LANE_SOURCE_7 = "lane_source.7",
        REPLAY_SLOT_1 = "replay.slot.1",
        REPLAY_SLOT_4 = "replay.slot.4",
    }
}

crate::slot::slots! {
    pub mod timer(super::RESULT.timers) {
        SCREEN = "screen",
        FADEOUT = "fadeout",
    }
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
