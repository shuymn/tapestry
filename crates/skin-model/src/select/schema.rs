#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

use crate::JUDGE_CLASS_MAX;
use crate::play::schema::{FPS_MAX, LANE_OPTION_MAX, YEAR_MAX};
use crate::schema::{Export, Field, FieldTy, Schema, TimerDef};

pub const VALUE_MAX: i32 = i32::MAX - 1;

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

const fn timer(name: &'static str) -> TimerDef {
    TimerDef { name, export: T }
}

pub static SELECTION: Schema = Schema {
    fields: &[
        flag("cursor.chart"),
        flag("cursor.folder"),
        flag("cursor.all"),
        value("cursor.charts"),
        flag("selected.played"),
        value("selected.plays"),
        flag("selected.best"),
        value("selected.ex"),
        value("selected.bp"),
        int("selected.lamp", 0, 10),
        flag("selected.max_ex_valid"),
        value("selected.max_ex"),
        flag("selected.rate_valid"),
        value("selected.rate_percent"),
        int("selected.rate_hundredths", 0, 99),
        int("selected.rank", 0, 7),
        value("selected.next_rank"),
        flag("selected.summary"),
        value("selected.notes"),
        value("selected.bpm_max"),
        value("selected.bpm_min"),
        flag("selected.bpm_change"),
        int("selected.level", -VALUE_MAX, VALUE_MAX),
        value("selected.length_min"),
        int("selected.length_sec", 0, 59),
        int("selected.judge_class", 0, JUDGE_CLASS_MAX),
        flag("selected.judge_class_valid"),
        value("selected.clears"),
        value("selected.fails"),
        value("selected.max_combo"),
        value("selected.point"),
        flag("selected.play_notes_valid"),
        value("selected.count.perfect"),
        value("selected.count.great"),
        value("selected.count.good"),
        value("selected.count.bad"),
        value("selected.count.poor"),
        value("selected.count.empty_poor"),
        value("selected.count.fast"),
        value("selected.count.slow"),
        value("selected.count.early.perfect"),
        value("selected.count.late.perfect"),
        value("selected.count.early.great"),
        value("selected.count.late.great"),
        value("selected.count.early.good"),
        value("selected.count.late.good"),
        value("selected.count.early.bad"),
        value("selected.count.late.bad"),
        value("selected.count.early.poor"),
        value("selected.count.late.poor"),
        value("selected.count.early.empty_poor"),
        value("selected.count.late.empty_poor"),
        value("selected.count.bad_poor"),
        value("selected.count.poor_miss"),
        value("selected.count.bad_poor_miss"),
        value("selected.rate.perfect"),
        value("selected.rate.great"),
        value("selected.rate.good"),
        value("selected.rate.bad"),
        value("selected.rate.poor"),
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
        flag("selected.stagefile"),
        flag("selected.banner"),
        flag("selected.info_valid"),
        value("selected.key_taps"),
        value("selected.key_longs"),
        value("selected.scratch_taps"),
        value("selected.scratch_longs"),
        value("selected.density_peak"),
        value("selected.density_end"),
        int("selected.density_end_hundredths", 0, 99),
        value("selected.density_average"),
        int("selected.density_average_hundredths", 0, 99),
        value("selected.total"),
        value("selected.main_bpm"),
        flag("selected.main_bpm_valid"),
        flag("selected.bga"),
        flag("selected.text"),
        flag("selected.stop"),
        flag("selected.replay.1"),
        flag("selected.replay.2"),
        flag("selected.replay.3"),
        flag("selected.replay.4"),
        int("ln_mode", 0, 2),
        int("settings.display_offset", -VALUE_MAX, VALUE_MAX),
        int("settings.volume_system", 0, 100),
        flag("settings.floating"),
        value("settings.duration"),
        value("settings.green"),
        int("settings.fix_hispeed", 0, 4),
        int("settings.order", -1, 4),
        int("settings.gauge", -1, 5),
        flag("settings.sudden"),
        flag("settings.lift"),
        flag("settings.hidden"),
        int("settings.gauge_shift", 0, 4),
        int("settings.gauge_shift_floor", 0, 2),
        int("settings.judge_algorithm", -1, 1),
        int("settings.volume_key", 0, 100),
        int("settings.volume_background", 0, 100),
        int("settings.bga", 0, 2),
        flag("settings.bga_shown"),
        int("settings.lane_option", 0, LANE_OPTION_MAX),
        int("assist.expand_judge", 0, 1),
        int("assist.constant", 0, 1),
        int("assist.judge_area", 0, 1),
        int("assist.legacy_note", 0, 1),
        int("assist.mark_note", 0, 1),
        int("assist.bpm_guide", 0, 1),
        int("assist.no_mine", 0, 1),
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
    ],
    timers: &[
        timer("screen"),
        timer("select.change"),
        timer("panel1"),
        timer("panel2"),
        timer("panel3"),
    ],
    enums: &[],
};

crate::slot::slots! {
    pub mod field(super::SELECTION.fields) {
        CURSOR_CHART = "cursor.chart",
        CURSOR_FOLDER = "cursor.folder",
        CURSOR_ALL = "cursor.all",
        CURSOR_CHARTS = "cursor.charts",
        SELECTED_PLAYED = "selected.played",
        SELECTED_PLAYS = "selected.plays",
        SELECTED_BEST = "selected.best",
        SELECTED_EX = "selected.ex",
        SELECTED_BP = "selected.bp",
        SELECTED_LAMP = "selected.lamp",
        SELECTED_MAX_EX_VALID = "selected.max_ex_valid",
        SELECTED_MAX_EX = "selected.max_ex",
        SELECTED_RATE_VALID = "selected.rate_valid",
        SELECTED_RATE_PERCENT = "selected.rate_percent",
        SELECTED_RATE_HUNDREDTHS = "selected.rate_hundredths",
        SELECTED_RANK = "selected.rank",
        SELECTED_NEXT_RANK = "selected.next_rank",
        SELECTED_SUMMARY = "selected.summary",
        SELECTED_NOTES = "selected.notes",
        SELECTED_BPM_MAX = "selected.bpm_max",
        SELECTED_BPM_MIN = "selected.bpm_min",
        SELECTED_BPM_CHANGE = "selected.bpm_change",
        SELECTED_LEVEL = "selected.level",
        SELECTED_LENGTH_MIN = "selected.length_min",
        SELECTED_LENGTH_SEC = "selected.length_sec",
        SELECTED_JUDGE_CLASS = "selected.judge_class",
        SELECTED_JUDGE_CLASS_VALID = "selected.judge_class_valid",
        SELECTED_CLEARS = "selected.clears",
        SELECTED_FAILS = "selected.fails",
        SELECTED_MAX_COMBO = "selected.max_combo",
        SELECTED_POINT = "selected.point",
        SELECTED_PLAY_NOTES_VALID = "selected.play_notes_valid",
        SELECTED_COUNT_PERFECT = "selected.count.perfect",
        SELECTED_COUNT_POOR = "selected.count.poor",
        SELECTED_COUNT_EMPTY_POOR = "selected.count.empty_poor",
        SELECTED_COUNT_FAST = "selected.count.fast",
        SELECTED_COUNT_SLOW = "selected.count.slow",
        SELECTED_COUNT_EARLY_PERFECT = "selected.count.early.perfect",
        SELECTED_COUNT_LATE_EMPTY_POOR = "selected.count.late.empty_poor",
        SELECTED_COUNT_BAD_POOR = "selected.count.bad_poor",
        SELECTED_COUNT_POOR_MISS = "selected.count.poor_miss",
        SELECTED_COUNT_BAD_POOR_MISS = "selected.count.bad_poor_miss",
        SELECTED_RATE_PERFECT = "selected.rate.perfect",
        SELECTED_RATE_POOR = "selected.rate.poor",
        PLAYER_TIME_H = "player.time_h",
        PLAYER_TIME_M = "player.time_m",
        PLAYER_TIME_S = "player.time_s",
        PLAYER_PLAYS = "player.plays",
        PLAYER_CLEARS = "player.clears",
        PLAYER_FAILS = "player.fails",
        PLAYER_COUNT_PERFECT = "player.count.perfect",
        PLAYER_COUNT_POOR = "player.count.poor",
        PLAYER_NOTES = "player.notes",
        SELECTED_STAGEFILE = "selected.stagefile",
        SELECTED_BANNER = "selected.banner",
        SELECTED_INFO_VALID = "selected.info_valid",
        SELECTED_KEY_TAPS = "selected.key_taps",
        SELECTED_SCRATCH_LONGS = "selected.scratch_longs",
        SELECTED_DENSITY_PEAK = "selected.density_peak",
        SELECTED_DENSITY_END = "selected.density_end",
        SELECTED_DENSITY_END_HUNDREDTHS = "selected.density_end_hundredths",
        SELECTED_DENSITY_AVERAGE = "selected.density_average",
        SELECTED_DENSITY_AVERAGE_HUNDREDTHS = "selected.density_average_hundredths",
        SELECTED_TOTAL = "selected.total",
        SELECTED_MAIN_BPM = "selected.main_bpm",
        SELECTED_MAIN_BPM_VALID = "selected.main_bpm_valid",
        SELECTED_BGA = "selected.bga",
        SELECTED_TEXT = "selected.text",
        SELECTED_STOP = "selected.stop",
        SELECTED_REPLAY_1 = "selected.replay.1",
        SELECTED_REPLAY_4 = "selected.replay.4",
        LN_MODE = "ln_mode",
        SETTINGS = "settings.display_offset",
        SETTINGS_DISPLAY_OFFSET = "settings.display_offset",
        SETTINGS_VOLUME_SYSTEM = "settings.volume_system",
        SETTINGS_FLOATING = "settings.floating",
        SETTINGS_DURATION = "settings.duration",
        SETTINGS_GREEN = "settings.green",
        SETTINGS_FIX_HISPEED = "settings.fix_hispeed",
        SETTINGS_ORDER = "settings.order",
        SETTINGS_GAUGE = "settings.gauge",
        SETTINGS_SUDDEN = "settings.sudden",
        SETTINGS_LIFT = "settings.lift",
        SETTINGS_HIDDEN = "settings.hidden",
        SETTINGS_GAUGE_SHIFT = "settings.gauge_shift",
        SETTINGS_GAUGE_SHIFT_FLOOR = "settings.gauge_shift_floor",
        SETTINGS_JUDGE_ALGORITHM = "settings.judge_algorithm",
        SETTINGS_VOLUME_KEY = "settings.volume_key",
        SETTINGS_VOLUME_BACKGROUND = "settings.volume_background",
        SETTINGS_BGA = "settings.bga",
        SETTINGS_BGA_SHOWN = "settings.bga_shown",
        SETTINGS_LANE_OPTION = "settings.lane_option",
        ASSIST_EXPAND_JUDGE = "assist.expand_judge",
        ASSIST_NO_MINE = "assist.no_mine",
        APP_FPS = "app.fps",
        CLOCK_YEAR = "clock.year",
        CLOCK_SECOND = "clock.second",
        APP_UPTIME_H = "app.uptime_h",
        APP_UPTIME_S = "app.uptime_s",
    }
}

crate::slot::slots! {
    pub mod timer(super::SELECTION.timers) {
        SCREEN = "screen",
        CHANGE = "select.change",
        PANEL1 = "panel1",
        PANEL2 = "panel2",
        PANEL3 = "panel3",
    }
}

#[cfg(test)]
mod tests {
    use super::{SELECTION, field, timer};

    #[test]
    fn the_selection_schema_is_sound_and_its_slots_match() {
        SELECTION.check().unwrap();
        assert_eq!(SELECTION.fields.len(), field::COUNT);
        assert_eq!(SELECTION.timers.len(), usize::from(timer::BUILTIN));
        let names: Vec<&str> = SELECTION.fields.iter().map(|f| f.name).collect();
        for (slot, name) in [
            (field::CURSOR_CHARTS, "cursor.charts"),
            (field::SELECTED_LAMP, "selected.lamp"),
            (field::SELECTED_RANK, "selected.rank"),
            (field::SELECTED_LEVEL, "selected.level"),
            (field::SELECTED_LENGTH_SEC, "selected.length_sec"),
            (field::SELECTED_CLEARS, "selected.clears"),
            (field::SELECTED_FAILS, "selected.fails"),
            (field::SELECTED_MAX_COMBO, "selected.max_combo"),
            (field::SELECTED_POINT, "selected.point"),
            (
                field::SELECTED_PLAY_NOTES_VALID,
                "selected.play_notes_valid",
            ),
            (field::SELECTED_COUNT_PERFECT, "selected.count.perfect"),
            (field::SELECTED_COUNT_POOR, "selected.count.poor"),
            (
                field::SELECTED_COUNT_EMPTY_POOR,
                "selected.count.empty_poor",
            ),
            (field::SELECTED_COUNT_FAST, "selected.count.fast"),
            (field::SELECTED_COUNT_SLOW, "selected.count.slow"),
            (
                field::SELECTED_COUNT_EARLY_PERFECT,
                "selected.count.early.perfect",
            ),
            (
                field::SELECTED_COUNT_LATE_EMPTY_POOR,
                "selected.count.late.empty_poor",
            ),
            (field::SELECTED_COUNT_BAD_POOR, "selected.count.bad_poor"),
            (field::SELECTED_COUNT_POOR_MISS, "selected.count.poor_miss"),
            (
                field::SELECTED_COUNT_BAD_POOR_MISS,
                "selected.count.bad_poor_miss",
            ),
            (field::SELECTED_RATE_PERFECT, "selected.rate.perfect"),
            (field::SELECTED_RATE_POOR, "selected.rate.poor"),
            (field::PLAYER_TIME_H, "player.time_h"),
            (field::PLAYER_TIME_M, "player.time_m"),
            (field::PLAYER_TIME_S, "player.time_s"),
            (field::PLAYER_PLAYS, "player.plays"),
            (field::PLAYER_CLEARS, "player.clears"),
            (field::PLAYER_FAILS, "player.fails"),
            (field::PLAYER_COUNT_PERFECT, "player.count.perfect"),
            (field::PLAYER_COUNT_POOR, "player.count.poor"),
            (field::PLAYER_NOTES, "player.notes"),
            (field::SELECTED_STAGEFILE, "selected.stagefile"),
            (field::SELECTED_BANNER, "selected.banner"),
            (field::SELECTED_INFO_VALID, "selected.info_valid"),
            (field::SELECTED_KEY_TAPS, "selected.key_taps"),
            (field::SELECTED_SCRATCH_LONGS, "selected.scratch_longs"),
            (field::SELECTED_DENSITY_PEAK, "selected.density_peak"),
            (field::SELECTED_DENSITY_END, "selected.density_end"),
            (
                field::SELECTED_DENSITY_END_HUNDREDTHS,
                "selected.density_end_hundredths",
            ),
            (field::SELECTED_DENSITY_AVERAGE, "selected.density_average"),
            (
                field::SELECTED_DENSITY_AVERAGE_HUNDREDTHS,
                "selected.density_average_hundredths",
            ),
            (field::SELECTED_TOTAL, "selected.total"),
            (field::SELECTED_MAIN_BPM, "selected.main_bpm"),
            (field::SELECTED_MAIN_BPM_VALID, "selected.main_bpm_valid"),
            (field::SELECTED_BGA, "selected.bga"),
            (field::SELECTED_TEXT, "selected.text"),
            (field::SELECTED_STOP, "selected.stop"),
            (field::SELECTED_REPLAY_1, "selected.replay.1"),
            (field::SELECTED_REPLAY_4, "selected.replay.4"),
            (field::LN_MODE, "ln_mode"),
            (field::SETTINGS, "settings.display_offset"),
            (field::SETTINGS_DISPLAY_OFFSET, "settings.display_offset"),
            (field::SETTINGS_VOLUME_SYSTEM, "settings.volume_system"),
            (field::SETTINGS_GREEN, "settings.green"),
            (field::SETTINGS_ORDER, "settings.order"),
            (field::SETTINGS_HIDDEN, "settings.hidden"),
            (field::SETTINGS_GAUGE_SHIFT, "settings.gauge_shift"),
            (
                field::SETTINGS_GAUGE_SHIFT_FLOOR,
                "settings.gauge_shift_floor",
            ),
            (field::SETTINGS_JUDGE_ALGORITHM, "settings.judge_algorithm"),
            (field::SETTINGS_VOLUME_KEY, "settings.volume_key"),
            (
                field::SETTINGS_VOLUME_BACKGROUND,
                "settings.volume_background",
            ),
            (field::SETTINGS_BGA, "settings.bga"),
            (field::SETTINGS_BGA_SHOWN, "settings.bga_shown"),
            (field::SETTINGS_LANE_OPTION, "settings.lane_option"),
            (field::ASSIST_EXPAND_JUDGE, "assist.expand_judge"),
            (field::ASSIST_EXPAND_JUDGE + 1, "assist.constant"),
            (field::ASSIST_EXPAND_JUDGE + 2, "assist.judge_area"),
            (field::ASSIST_EXPAND_JUDGE + 3, "assist.legacy_note"),
            (field::ASSIST_EXPAND_JUDGE + 4, "assist.mark_note"),
            (field::ASSIST_EXPAND_JUDGE + 5, "assist.bpm_guide"),
            (field::ASSIST_NO_MINE, "assist.no_mine"),
            (field::APP_FPS, "app.fps"),
            (field::CLOCK_YEAR, "clock.year"),
            (field::CLOCK_SECOND, "clock.second"),
            (field::APP_UPTIME_H, "app.uptime_h"),
            (field::APP_UPTIME_S, "app.uptime_s"),
        ] {
            assert_eq!(names[usize::from(slot)], name);
        }
        assert_eq!(
            names[usize::from(field::SELECTED_STAGEFILE)..=usize::from(field::SELECTED_INFO_VALID)],
            [
                "selected.stagefile",
                "selected.banner",
                "selected.info_valid"
            ]
        );
        assert_eq!(field::SETTINGS, field::LN_MODE + 1);
        assert_eq!(
            SELECTION.timers[usize::from(timer::CHANGE)].name,
            "select.change"
        );
        assert_eq!(SELECTION.timers[usize::from(timer::PANEL3)].name, "panel3");
        for f in SELECTION
            .fields
            .get(usize::from(field::APP_FPS)..=usize::from(field::APP_UPTIME_S))
            .unwrap()
        {
            let (_, play) = crate::PLAY.field(f.name).unwrap();
            assert_eq!(f.ty, play.ty, "{}", f.name);
        }
    }
}
