//! The selection screen's schema: the fields and built-in timers a
//! selection skin reads, each at a fixed slot, filled from the selection
//! view (docs/stage3.md §3, the Selection profile).

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

use crate::JUDGE_CLASS_MAX;
use crate::play::schema::{FPS_MAX, LANE_OPTION_MAX, YEAR_MAX};
use crate::schema::{Export, Field, FieldTy, Schema, TimerDef};

/// The largest value an integer field reads: one below `i32::MAX`, which a
/// source number widget reserves, as play's readouts.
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

/// The selection screen's state: the cursor's row and the chart under it,
/// from the selection view; the settings; the application's readouts,
/// play's fields of the same names, from each frame; timers from the
/// screen's lifetime and its UI events.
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
        int(
            "selected.lamp",
            0,
            // `LampKey::COUNT - 1`.
            10,
        ),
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

/// The field slots of [`SELECTION`].
pub mod field {
    crate::slot::slots! {
        field(super::SELECTION.fields);
        /// Whether the cursor is on a chart row.
        CURSOR_CHART = "cursor.chart",
        /// Whether the cursor is on a folder row.
        CURSOR_FOLDER = "cursor.folder",
        /// Whether the cursor is on the "all charts" row.
        CURSOR_ALL = "cursor.all",
        /// The listed charts under a folder row or the "all charts" row under
        /// the cursor; 0 on another row.
        CURSOR_CHARTS = "cursor.charts",
        /// Whether the chart under the cursor was played under the chosen
        /// preset.
        SELECTED_PLAYED = "selected.played",
        /// Its plays; 0 while `selected.played` is false.
        SELECTED_PLAYS = "selected.plays",
        /// Whether it has a best under the chosen preset.
        SELECTED_BEST = "selected.best",
        /// The best's EX score; 0 while `selected.best` is false.
        SELECTED_EX = "selected.ex",
        /// The best's BP.
        SELECTED_BP = "selected.bp",
        /// Its lamp, a [`LampKey`](crate::LampKey) index: `NoPlay` without a
        /// best, and on a row that is not a chart.
        SELECTED_LAMP = "selected.lamp",
        /// Whether the largest EX score its summary allows is known.
        SELECTED_MAX_EX_VALID = "selected.max_ex_valid",
        /// That largest EX score; 0 while unknown.
        SELECTED_MAX_EX = "selected.max_ex",
        /// Whether the rate and rank are known: a best and a largest EX score
        /// above 0.
        SELECTED_RATE_VALID = "selected.rate_valid",
        /// `⌊100 · ex / max_ex⌋`.
        SELECTED_RATE_PERCENT = "selected.rate_percent",
        /// `⌊10 000 · ex / max_ex⌋ mod 100`.
        SELECTED_RATE_HUNDREDTHS = "selected.rate_hundredths",
        /// The rank, 0 (lowest) to 7 (highest): the greatest `k` with
        /// `27 · ex ≥ low_k · max_ex`, `low` being 0, 6, 9, 12, 15, 18, 21, 24.
        SELECTED_RANK = "selected.rank",
        /// The EX score to the next rank, or to the largest at the top rank.
        SELECTED_NEXT_RANK = "selected.next_rank",
        /// Whether the chart has a summary.
        SELECTED_SUMMARY = "selected.summary",
        /// Its judged notes: taps and long notes.
        SELECTED_NOTES = "selected.notes",
        /// Its fastest and slowest tempos, whole BPM rounded down.
        SELECTED_BPM_MAX = "selected.bpm_max",
        SELECTED_BPM_MIN = "selected.bpm_min",
        /// Whether its tempos differ.
        SELECTED_BPM_CHANGE = "selected.bpm_change",
        /// Its `#PLAYLEVEL` as a number.
        SELECTED_LEVEL = "selected.level",
        /// Its length's whole minutes, and the seconds past them.
        SELECTED_LENGTH_MIN = "selected.length_min",
        SELECTED_LENGTH_SEC = "selected.length_sec",
        /// The chart's judgment class, 0 the hardest to 4 the easiest, from
        /// its library entry's rank with one validation, as the reference's
        /// song database computes it; 0 and not valid without a class or off a
        /// chart row.
        SELECTED_JUDGE_CLASS = "selected.judge_class",
        SELECTED_JUDGE_CLASS_VALID = "selected.judge_class_valid",
        /// The counted plays that were clears, and the plays less them; 0
        /// while `selected.played` is false.
        SELECTED_CLEARS = "selected.clears",
        SELECTED_FAILS = "selected.fails",
        /// The best max combo, of any counted play; 0 without a best.
        SELECTED_MAX_COMBO = "selected.max_combo",
        /// The best EX play's point score
        /// ([`BestPlay::point`](crate::BestPlay::point)); 0 without one.
        SELECTED_POINT = "selected.point",
        /// Whether the best EX play's notes are known and above 0, which its
        /// judgment rates divide by.
        SELECTED_PLAY_NOTES_VALID = "selected.play_notes_valid",
        /// The best EX play's judgments, PERFECT to POOR, then its empty
        /// POORs, FAST and SLOW, as the result's `count.*` fields; 0 without
        /// one.
        SELECTED_COUNT_PERFECT = "selected.count.perfect",
        SELECTED_COUNT_POOR = "selected.count.poor",
        SELECTED_COUNT_EMPTY_POOR = "selected.count.empty_poor",
        SELECTED_COUNT_FAST = "selected.count.fast",
        SELECTED_COUNT_SLOW = "selected.count.slow",
        /// Each kind's early and late judgments in pairs, PERFECT to POOR,
        /// then the empty POORs'.
        SELECTED_COUNT_EARLY_PERFECT = "selected.count.early.perfect",
        SELECTED_COUNT_LATE_EMPTY_POOR = "selected.count.late.empty_poor",
        /// BAD and POOR, POOR and the empty POORs, and all three.
        SELECTED_COUNT_BAD_POOR = "selected.count.bad_poor",
        SELECTED_COUNT_POOR_MISS = "selected.count.poor_miss",
        SELECTED_COUNT_BAD_POOR_MISS = "selected.count.bad_poor_miss",
        /// Each judgment's count, PERFECT to POOR, in whole percent of the
        /// best EX play's notes, rounded down; 0 while
        /// `selected.play_notes_valid` is false.
        SELECTED_RATE_PERFECT = "selected.rate.perfect",
        SELECTED_RATE_POOR = "selected.rate.poor",
        /// The player's totals over every counted play
        /// ([`PlayerTotals`](crate::PlayerTotals)), on every row kind, a folder's too: their play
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
        /// Whether the cursor's chart's stage file and banner are drawable
        /// (options 190 to 193): they read the table the frame builds from
        /// the displayed update's cursor chart, true when it names a resident
        /// slot of the live pool generation holding that image, false while
        /// that chart is pending or absent. The player writes them after the
        /// view's fields, which reset them.
        SELECTED_STAGEFILE = "selected.stagefile",
        SELECTED_BANNER = "selected.banner",
        /// Whether the chart has the scan's preview numbers: its draw with
        /// seed 0 loaded (design.md "Loading and Song Selection", Summaries).
        SELECTED_INFO_VALID = "selected.info_valid",
        /// Its key taps, key long notes, scratch taps and scratch long notes,
        /// then the rest of its preview numbers; each 0 while
        /// `selected.info_valid` is false.
        SELECTED_KEY_TAPS = "selected.key_taps",
        SELECTED_SCRATCH_LONGS = "selected.scratch_longs",
        /// The most notes in any 1× second.
        SELECTED_DENSITY_PEAK = "selected.density_peak",
        /// The end density's whole notes per second, and its hundredths.
        SELECTED_DENSITY_END = "selected.density_end",
        SELECTED_DENSITY_END_HUNDREDTHS = "selected.density_end_hundredths",
        /// The average density's whole notes per second, and its hundredths.
        SELECTED_DENSITY_AVERAGE = "selected.density_average",
        SELECTED_DENSITY_AVERAGE_HUNDREDTHS = "selected.density_average_hundredths",
        /// The gauge's TOTAL as the source validates it, truncated.
        SELECTED_TOTAL = "selected.total",
        /// The MAIN tempo in whole BPM, rounded down: 0 for a chart whose
        /// notes weigh nothing; not valid while it is unknown.
        SELECTED_MAIN_BPM = "selected.main_bpm",
        SELECTED_MAIN_BPM_VALID = "selected.main_bpm_valid",
        /// Whether its library entry has the BGA flag: a `#BMPxx` definition
        /// naming a file.
        SELECTED_BGA = "selected.bga",
        /// Whether its library entry's seed-0 branch shows a `#TEXT` (a
        /// channel-99 event naming a defined, non-empty `#TEXTxx`); false
        /// without a summary.
        SELECTED_TEXT = "selected.text",
        /// Whether that branch stops: a STOP of positive length stays in its
        /// play timeline; false without a summary.
        SELECTED_STOP = "selected.stop",
        SELECTED_REPLAY_1 = "selected.replay.1",
        SELECTED_REPLAY_4 = "selected.replay.4",
        /// The player's LN mode: 0 LN, 1 CN, 2 HCN.
        LN_MODE = "ln_mode",
        /// The settings' fields, then the application's readouts, from here
        /// on, which a view leaves as they are
        /// ([`SelectionSettings`](crate::SelectionSettings),
        /// [`SelectionFrame::app`](crate::SelectionFrame::app)).
        SETTINGS = "settings.display_offset",
        /// The display offset in whole ms.
        SETTINGS_DISPLAY_OFFSET = "settings.display_offset",
        /// The system volume's number, its whole percent rounded half up.
        SETTINGS_VOLUME_SYSTEM = "settings.volume_system",
        /// Whether the hi-speed is Floating.
        SETTINGS_FLOATING = "settings.floating",
        /// In Floating, the travel duration of the target green number `G`,
        /// `⌊5 · G / 3⌋` ms, and `G`; 0 in Classic.
        SETTINGS_DURATION = "settings.duration",
        SETTINGS_GREEN = "settings.green",
        /// The source's fixed hi-speed index: 0 in Classic; in Floating 1 to
        /// 4 by the reference tempo, start, maximum, main and minimum.
        SETTINGS_FIX_HISPEED = "settings.fix_hispeed",
        /// The source's sorter index of the order: title 0, artist 1, level 4;
        /// −1 for an order it has no sorter for.
        SETTINGS_ORDER = "settings.order",
        /// The displayed gauge's look, assist-easy 0 to hazard 5; −1 without
        /// one.
        SETTINGS_GAUGE = "settings.gauge",
        /// Whether SUDDEN+, LIFT and HIDDEN+ are on.
        SETTINGS_SUDDEN = "settings.sudden",
        SETTINGS_LIFT = "settings.lift",
        SETTINGS_HIDDEN = "settings.hidden",
        SETTINGS_GAUGE_SHIFT = "settings.gauge_shift",
        SETTINGS_GAUGE_SHIFT_FLOOR = "settings.gauge_shift_floor",
        /// The source's judgment-algorithm index of the chosen preset's press
        /// assignment: 0 (combo) for combo priority, 1 (duration) for the
        /// nearest note, earlier at a tie; −1 without a preset.
        SETTINGS_JUDGE_ALGORITHM = "settings.judge_algorithm",
        /// The key and background volumes' numbers, each its whole percent
        /// rounded half up.
        SETTINGS_VOLUME_KEY = "settings.volume_key",
        SETTINGS_VOLUME_BACKGROUND = "settings.volume_background",
        /// The BGA setting (`[bga] mode`): 0 on, 1 autoplay, 2 off, the
        /// source's numbering; and whether it shows a play's BGA in this
        /// session (options 40 and 41).
        SETTINGS_BGA = "settings.bga",
        SETTINGS_BGA_SHOWN = "settings.bga_shown",
        /// The lane option the next chart chosen plays with, as the option
        /// panels leave it (design.md "Lane Options"), numbered as play's
        /// `lane_option`.
        SETTINGS_LANE_OPTION = "settings.lane_option",
        /// The seven assist options the next chart chosen plays with, 1 when
        /// on, in `AssistOptions`' bit order: `expand_judge` first, `no_mine`
        /// last.
        ASSIST_EXPAND_JUDGE = "assist.expand_judge",
        ASSIST_NO_MINE = "assist.no_mine",
        /// The application's readouts of the frame
        /// ([`SelectionFrame::app`](crate::SelectionFrame::app)), as play's
        /// fields of the same names, after the settings: the frames presented
        /// in the last second, the local year, month (1 to 12), day, 24-hour
        /// hour, minute and second, then the uptime's whole hours (unwrapped),
        /// its minutes within the hour and its seconds within the minute.
        APP_FPS = "app.fps",
        CLOCK_YEAR = "clock.year",
        CLOCK_SECOND = "clock.second",
        APP_UPTIME_H = "app.uptime_h",
        APP_UPTIME_S = "app.uptime_s",
    }

    /// The number of fields.
    pub const COUNT: usize = super::SELECTION.fields.len();
}

/// The built-in timer slots of [`SELECTION`]; `when` timers follow from
/// [`BUILTIN`](timer::BUILTIN).
pub mod timer {
    crate::slot::slots! {
        timer(super::SELECTION.timers);
        /// The screen's entry.
        SCREEN = "screen",
        /// The cursor's latest move.
        CHANGE = "select.change",
        /// Panel 1 to 3's opening; off while it is closed.
        PANEL1 = "panel1",
        PANEL2 = "panel2",
        PANEL3 = "panel3",
    }

    /// The number of built-in timers.
    pub const BUILTIN: u16 = crate::slot::timer_count(super::SELECTION.timers);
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
        // The image fields, then the preview fields, the BGA flag and the
        // `#TEXT` and STOP facts, the last before the settings, which a view
        // leaves as they are.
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
        // The application's readouts read as play's fields of the same
        // names, with the same ranges.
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
