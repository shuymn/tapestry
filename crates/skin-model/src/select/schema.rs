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
    /// Whether the cursor is on a chart row.
    pub const CURSOR_CHART: u16 = 0;
    /// Whether the cursor is on a folder row.
    pub const CURSOR_FOLDER: u16 = 1;
    /// Whether the cursor is on the "all charts" row.
    pub const CURSOR_ALL: u16 = 2;
    /// The listed charts under a folder row or the "all charts" row under
    /// the cursor; 0 on another row.
    pub const CURSOR_CHARTS: u16 = 3;
    /// Whether the chart under the cursor was played under the chosen
    /// preset.
    pub const SELECTED_PLAYED: u16 = 4;
    /// Its plays; 0 while `selected.played` is false.
    pub const SELECTED_PLAYS: u16 = 5;
    /// Whether it has a best under the chosen preset.
    pub const SELECTED_BEST: u16 = 6;
    /// The best's EX score; 0 while `selected.best` is false.
    pub const SELECTED_EX: u16 = 7;
    /// The best's BP.
    pub const SELECTED_BP: u16 = 8;
    /// Its lamp, a [`LampKey`](crate::LampKey) index: `NoPlay` without a
    /// best, and on a row that is not a chart.
    pub const SELECTED_LAMP: u16 = 9;
    /// Whether the largest EX score its summary allows is known.
    pub const SELECTED_MAX_EX_VALID: u16 = 10;
    /// That largest EX score; 0 while unknown.
    pub const SELECTED_MAX_EX: u16 = 11;
    /// Whether the rate and rank are known: a best and a largest EX score
    /// above 0.
    pub const SELECTED_RATE_VALID: u16 = 12;
    /// `⌊100 · ex / max_ex⌋`.
    pub const SELECTED_RATE_PERCENT: u16 = 13;
    /// `⌊10 000 · ex / max_ex⌋ mod 100`.
    pub const SELECTED_RATE_HUNDREDTHS: u16 = 14;
    /// The rank, 0 (lowest) to 7 (highest): the greatest `k` with
    /// `27 · ex ≥ low_k · max_ex`, `low` being 0, 6, 9, 12, 15, 18, 21, 24.
    pub const SELECTED_RANK: u16 = 15;
    /// The EX score to the next rank, or to the largest at the top rank.
    pub const SELECTED_NEXT_RANK: u16 = 16;
    /// Whether the chart has a summary.
    pub const SELECTED_SUMMARY: u16 = 17;
    /// Its judged notes: taps and long notes.
    pub const SELECTED_NOTES: u16 = 18;
    /// Its fastest and slowest tempos, whole BPM rounded down.
    pub const SELECTED_BPM_MAX: u16 = 19;
    pub const SELECTED_BPM_MIN: u16 = 20;
    /// Whether its tempos differ.
    pub const SELECTED_BPM_CHANGE: u16 = 21;
    /// Its `#PLAYLEVEL` as a number.
    pub const SELECTED_LEVEL: u16 = 22;
    /// Its length's whole minutes, and the seconds past them.
    pub const SELECTED_LENGTH_MIN: u16 = 23;
    pub const SELECTED_LENGTH_SEC: u16 = 24;
    /// The chart's judgment class, 0 the hardest to 4 the easiest, from
    /// its library entry's rank with one validation, as the reference's
    /// song database computes it; 0 and not valid without a class or off a
    /// chart row.
    pub const SELECTED_JUDGE_CLASS: u16 = 25;
    pub const SELECTED_JUDGE_CLASS_VALID: u16 = 26;
    /// The counted plays that were clears, and the plays less them; 0
    /// while `selected.played` is false.
    pub const SELECTED_CLEARS: u16 = 27;
    pub const SELECTED_FAILS: u16 = 28;
    /// The best max combo, of any counted play; 0 without a best.
    pub const SELECTED_MAX_COMBO: u16 = 29;
    /// The best EX play's point score
    /// ([`BestPlay::point`](crate::BestPlay::point)); 0 without one.
    pub const SELECTED_POINT: u16 = 30;
    /// Whether the best EX play's notes are known and above 0, which its
    /// judgment rates divide by.
    pub const SELECTED_PLAY_NOTES_VALID: u16 = 31;
    /// The best EX play's judgments, PERFECT to POOR, then its empty
    /// POORs, FAST and SLOW, as the result's `count.*` fields; 0 without
    /// one.
    pub const SELECTED_COUNT_PERFECT: u16 = 32;
    pub const SELECTED_COUNT_POOR: u16 = 36;
    pub const SELECTED_COUNT_EMPTY_POOR: u16 = 37;
    pub const SELECTED_COUNT_FAST: u16 = 38;
    pub const SELECTED_COUNT_SLOW: u16 = 39;
    /// Each kind's early and late judgments in pairs, PERFECT to POOR,
    /// then the empty POORs'.
    pub const SELECTED_COUNT_EARLY_PERFECT: u16 = 40;
    pub const SELECTED_COUNT_LATE_EMPTY_POOR: u16 = 51;
    /// BAD and POOR, POOR and the empty POORs, and all three.
    pub const SELECTED_COUNT_BAD_POOR: u16 = 52;
    pub const SELECTED_COUNT_POOR_MISS: u16 = 53;
    pub const SELECTED_COUNT_BAD_POOR_MISS: u16 = 54;
    /// Each judgment's count, PERFECT to POOR, in whole percent of the
    /// best EX play's notes, rounded down; 0 while
    /// `selected.play_notes_valid` is false.
    pub const SELECTED_RATE_PERFECT: u16 = 55;
    pub const SELECTED_RATE_POOR: u16 = 59;
    /// The player's totals over every counted play
    /// ([`PlayerTotals`](crate::PlayerTotals)), on every row kind, a folder's too: their play
    /// time's whole hours, minutes and seconds, each split from the full
    /// total; the plays, the clears and the plays less them; the PERFECT
    /// to POOR totals; and PERFECT to BAD. Each saturates at
    /// [`VALUE_MAX`](super::VALUE_MAX).
    pub const PLAYER_TIME_H: u16 = SELECTED_RATE_POOR + 1;
    pub const PLAYER_TIME_M: u16 = PLAYER_TIME_H + 1;
    pub const PLAYER_TIME_S: u16 = PLAYER_TIME_H + 2;
    pub const PLAYER_PLAYS: u16 = PLAYER_TIME_H + 3;
    pub const PLAYER_CLEARS: u16 = PLAYER_TIME_H + 4;
    pub const PLAYER_FAILS: u16 = PLAYER_TIME_H + 5;
    pub const PLAYER_COUNT_PERFECT: u16 = PLAYER_TIME_H + 6;
    pub const PLAYER_COUNT_POOR: u16 = PLAYER_TIME_H + 10;
    pub const PLAYER_NOTES: u16 = PLAYER_TIME_H + 11;
    /// Whether the cursor's chart's stage file and banner are drawable
    /// (options 190 to 193): they read the table the frame builds from
    /// the displayed update's cursor chart, true when it names a resident
    /// slot of the live pool generation holding that image, false while
    /// that chart is pending or absent. The player writes them after the
    /// view's fields, which reset them.
    pub const SELECTED_STAGEFILE: u16 = PLAYER_NOTES + 1;
    pub const SELECTED_BANNER: u16 = SELECTED_STAGEFILE + 1;
    /// Whether the chart has the scan's preview numbers: its draw with
    /// seed 0 loaded (design.md "Loading and Song Selection", Summaries).
    pub const SELECTED_INFO_VALID: u16 = SELECTED_BANNER + 1;
    /// Its key taps, key long notes, scratch taps and scratch long notes,
    /// then the rest of its preview numbers; each 0 while
    /// `selected.info_valid` is false.
    pub const SELECTED_KEY_TAPS: u16 = SELECTED_INFO_VALID + 1;
    pub const SELECTED_SCRATCH_LONGS: u16 = SELECTED_INFO_VALID + 4;
    /// The most notes in any 1× second.
    pub const SELECTED_DENSITY_PEAK: u16 = SELECTED_INFO_VALID + 5;
    /// The end density's whole notes per second, and its hundredths.
    pub const SELECTED_DENSITY_END: u16 = SELECTED_INFO_VALID + 6;
    pub const SELECTED_DENSITY_END_HUNDREDTHS: u16 = SELECTED_INFO_VALID + 7;
    /// The average density's whole notes per second, and its hundredths.
    pub const SELECTED_DENSITY_AVERAGE: u16 = SELECTED_INFO_VALID + 8;
    pub const SELECTED_DENSITY_AVERAGE_HUNDREDTHS: u16 = SELECTED_INFO_VALID + 9;
    /// The gauge's TOTAL as the source validates it, truncated.
    pub const SELECTED_TOTAL: u16 = SELECTED_INFO_VALID + 10;
    /// The MAIN tempo in whole BPM, rounded down: 0 for a chart whose
    /// notes weigh nothing; not valid while it is unknown.
    pub const SELECTED_MAIN_BPM: u16 = SELECTED_INFO_VALID + 11;
    pub const SELECTED_MAIN_BPM_VALID: u16 = SELECTED_INFO_VALID + 12;
    /// Whether its library entry has the BGA flag: a `#BMPxx` definition
    /// naming a file.
    pub const SELECTED_BGA: u16 = SELECTED_MAIN_BPM_VALID + 1;
    /// Whether its library entry's seed-0 branch shows a `#TEXT` (a
    /// channel-99 event naming a defined, non-empty `#TEXTxx`); false
    /// without a summary.
    pub const SELECTED_TEXT: u16 = SELECTED_BGA + 1;
    /// Whether that branch stops: a STOP of positive length stays in its
    /// play timeline; false without a summary.
    pub const SELECTED_STOP: u16 = SELECTED_BGA + 2;
    pub const SELECTED_REPLAY_1: u16 = SELECTED_STOP + 1;
    pub const SELECTED_REPLAY_4: u16 = SELECTED_REPLAY_1 + 3;
    /// The player's LN mode: 0 LN, 1 CN, 2 HCN.
    pub const LN_MODE: u16 = SELECTED_REPLAY_4 + 1;
    /// The settings' fields, then the application's readouts, from here
    /// on, which a view leaves as they are
    /// ([`SelectionSettings`](crate::SelectionSettings),
    /// [`SelectionFrame::app`](crate::SelectionFrame::app)).
    pub const SETTINGS: u16 = LN_MODE + 1;
    /// The display offset in whole ms.
    pub const SETTINGS_DISPLAY_OFFSET: u16 = SETTINGS;
    /// The system volume's number, its whole percent rounded half up.
    pub const SETTINGS_VOLUME_SYSTEM: u16 = SETTINGS + 1;
    /// Whether the hi-speed is Floating.
    pub const SETTINGS_FLOATING: u16 = SETTINGS + 2;
    /// In Floating, the travel duration of the target green number `G`,
    /// `⌊5 · G / 3⌋` ms, and `G`; 0 in Classic.
    pub const SETTINGS_DURATION: u16 = SETTINGS + 3;
    pub const SETTINGS_GREEN: u16 = SETTINGS + 4;
    /// The source's fixed hi-speed index: 0 in Classic; in Floating 1 to
    /// 4 by the reference tempo, start, maximum, main and minimum.
    pub const SETTINGS_FIX_HISPEED: u16 = SETTINGS + 5;
    /// The source's sorter index of the order: title 0, artist 1, level 4;
    /// −1 for an order it has no sorter for.
    pub const SETTINGS_ORDER: u16 = SETTINGS + 6;
    /// The displayed gauge's look, assist-easy 0 to hazard 5; −1 without
    /// one.
    pub const SETTINGS_GAUGE: u16 = SETTINGS + 7;
    /// Whether SUDDEN+, LIFT and HIDDEN+ are on.
    pub const SETTINGS_SUDDEN: u16 = SETTINGS + 8;
    pub const SETTINGS_LIFT: u16 = SETTINGS + 9;
    pub const SETTINGS_HIDDEN: u16 = SETTINGS + 10;
    /// The failure handling `player.toml` sets, numbered as the imported
    /// skins draw it: 0 close, 1 play-to-end, 4 auto-shift; and the
    /// auto-shift floor: 0 assist-easy, 1 easy, 2 normal.
    pub const SETTINGS_GAUGE_SHIFT: u16 = SETTINGS_HIDDEN + 1;
    pub const SETTINGS_GAUGE_SHIFT_FLOOR: u16 = SETTINGS_GAUGE_SHIFT + 1;
    /// The source's judgment-algorithm index of the chosen preset's press
    /// assignment: 0 (combo) for combo priority, 1 (duration) for the
    /// nearest note, earlier at a tie; −1 without a preset.
    pub const SETTINGS_JUDGE_ALGORITHM: u16 = SETTINGS_GAUGE_SHIFT_FLOOR + 1;
    /// The key and background volumes' numbers, each its whole percent
    /// rounded half up.
    pub const SETTINGS_VOLUME_KEY: u16 = SETTINGS_JUDGE_ALGORITHM + 1;
    pub const SETTINGS_VOLUME_BACKGROUND: u16 = SETTINGS_VOLUME_KEY + 1;
    /// The BGA setting (`[bga] mode`): 0 on, 1 autoplay, 2 off, the
    /// source's numbering; and whether it shows a play's BGA in this
    /// session (options 40 and 41).
    pub const SETTINGS_BGA: u16 = SETTINGS_VOLUME_BACKGROUND + 1;
    pub const SETTINGS_BGA_SHOWN: u16 = SETTINGS_BGA + 1;
    /// The lane option the next chart chosen plays with, as the option
    /// panels leave it (design.md "Lane Options"), numbered as play's
    /// `lane_option`.
    pub const SETTINGS_LANE_OPTION: u16 = SETTINGS_BGA_SHOWN + 1;
    /// The seven assist options the next chart chosen plays with, 1 when
    /// on, in `AssistOptions`' bit order: `expand_judge` first, `no_mine`
    /// last.
    pub const ASSIST_EXPAND_JUDGE: u16 = SETTINGS_LANE_OPTION + 1;
    pub const ASSIST_NO_MINE: u16 = ASSIST_EXPAND_JUDGE + 6;
    /// The application's readouts of the frame
    /// ([`SelectionFrame::app`](crate::SelectionFrame::app)), as play's
    /// fields of the same names, after the settings: the frames presented
    /// in the last second, the local year, month (1 to 12), day, 24-hour
    /// hour, minute and second, then the uptime's whole hours (unwrapped),
    /// its minutes within the hour and its seconds within the minute.
    pub const APP_FPS: u16 = ASSIST_NO_MINE + 1;
    pub const CLOCK_YEAR: u16 = APP_FPS + 1;
    pub const CLOCK_SECOND: u16 = APP_FPS + 6;
    pub const APP_UPTIME_H: u16 = APP_FPS + 7;
    pub const APP_UPTIME_S: u16 = APP_FPS + 9;
    /// The number of fields.
    pub const COUNT: usize = APP_UPTIME_S as usize + 1;
}

/// The built-in timer slots of [`SELECTION`]; `when` timers follow from
/// [`BUILTIN`](timer::BUILTIN).
pub mod timer {
    /// The screen's entry.
    pub const SCREEN: u16 = 0;
    /// The cursor's latest move.
    pub const CHANGE: u16 = 1;
    /// Panel 1 to 3's opening; off while it is closed.
    pub const PANEL1: u16 = 2;
    pub const PANEL2: u16 = 3;
    pub const PANEL3: u16 = 4;
    /// The number of built-in timers.
    pub const BUILTIN: u16 = 5;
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
