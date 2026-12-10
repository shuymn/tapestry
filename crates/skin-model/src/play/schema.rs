#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

use bms_model::Lane;

use crate::schema::{EnumDef, EnumId, Export, Field, FieldTy, Schema, TimerDef};

pub const MAX_COUNT: i32 = 9_999_999;
pub const GAUGE_PERMILLE: i32 = 1_000;
pub const RATE_BASIS_POINTS: i32 = 10_000;
pub const GAUGE_KIND_ENUM: EnumId = EnumId(0);
pub const READOUT_MAX: i32 = i32::MAX - 1;
pub(crate) const READOUT_MAX_U32: u32 = READOUT_MAX.unsigned_abs();
pub const LANE_JUDGE_MAX: i32 = 11;
pub const PROGRESS_FULL: i32 = 1_000_000;
pub const DIFFICULTY_MAX: i32 = 5;
pub const JUDGE_CLASS_MAX: i32 = 4;
pub const COVER_PERMILLE: i32 = 1_000;
pub const GREEN_MAX: i32 = READOUT_MAX / 5 * 3 + READOUT_MAX % 5 * 3 / 5;
pub const RANK_TWENTY_SEVENTHS: [u32; 8] = [24, 21, 18, 15, 12, 9, 6, 0];
pub const FIX_HISPEED_MAX: i32 = 4;
pub const LANE_OPTION_MAX: i32 = 4;
pub const FPS_MAX: i32 = 1_024;
pub const YEAR_MAX: i32 = 30_827;
const NATIVE_HISPEED_MAX: i32 = 2_000;
pub(crate) const NATIVE_TARGET_MAX: i32 = 6_000;

const fn int(name: &'static str, hi: i32, export: Export) -> Field {
    Field {
        name,
        ty: FieldTy::Int { lo: 0, hi },
        export,
    }
}

const fn flag(name: &'static str, export: Export) -> Field {
    Field {
        name,
        ty: FieldTy::Bool,
        export,
    }
}

const fn rate(name: &'static str) -> Field {
    Field {
        name,
        ty: FieldTy::Int {
            lo: 0,
            hi: i32::MAX,
        },
        export: E,
    }
}

const fn count(name: &'static str, export: Export) -> Field {
    Field {
        name,
        ty: FieldTy::Int {
            lo: 0,
            hi: MAX_COUNT,
        },
        export,
    }
}

const fn diff(name: &'static str) -> Field {
    Field {
        name,
        ty: FieldTy::Int {
            lo: -MAX_COUNT,
            hi: MAX_COUNT,
        },
        export: E,
    }
}

const fn timer(name: &'static str, export: Export) -> TimerDef {
    TimerDef { name, export }
}

const E: Export = Export::Exportable;
const T: Export = Export::TapestryOnly;

pub static PLAY: Schema = Schema {
    fields: &[
        count("combo", E),
        count("max_combo", E),
        count("ex_score", E),
        count("bp", E),
        count("count.perfect", E),
        count("count.great", E),
        count("count.good", E),
        count("count.bad", E),
        count("count.poor", E),
        count("count.empty_poor", T),
        count("notes", E),
        Field {
            name: "gauge",
            ty: FieldTy::Int {
                lo: 0,
                hi: GAUGE_PERMILLE,
            },
            export: E,
        },
        Field {
            name: "load.percent",
            ty: FieldTy::Int { lo: 0, hi: 100 },
            export: E,
        },
        rate("rate.current_bp"),
        rate("rate.whole_bp"),
        Field {
            name: "gauge.kind",
            ty: FieldTy::Enum(GAUGE_KIND_ENUM),
            export: E,
        },
        Field {
            name: "gauge.valid",
            ty: FieldTy::Bool,
            export: E,
        },
        int("bpm.current_x100", READOUT_MAX, T),
        int("bpm.min_x100", READOUT_MAX, T),
        int("bpm.max_x100", READOUT_MAX, T),
        flag("bpm.current_valid", T),
        flag("bpm.range_valid", T),
        int("time.remaining_s", i32::MAX, T),
        int("time.elapsed_s", i32::MAX, E),
        int("cover.permille", COVER_PERMILLE, E),
        int("lift.permille", COVER_PERMILLE, E),
        int("hidden.permille", COVER_PERMILLE, E),
        int("cover.absolute_permille", COVER_PERMILLE, E),
        flag("cover.enabled", E),
        flag("lift.enabled", E),
        flag("hidden.enabled", E),
        flag("cover.adjusting", E),
        int("hispeed.x100", READOUT_MAX, E),
        flag("hispeed.valid", E),
        int("duration.ms", READOUT_MAX, E),
        int("duration.green", GREEN_MAX, E),
        flag("duration.valid", E),
        count("count.fast", E),
        count("count.slow", E),
        count("count.early.perfect", E),
        count("count.late.perfect", E),
        count("count.early.great", E),
        count("count.late.great", E),
        count("count.early.good", E),
        count("count.late.good", E),
        count("count.early.bad", E),
        count("count.late.bad", E),
        count("count.early.poor", E),
        count("count.late.poor", E),
        count("count.early.empty_poor", E),
        count("count.late.empty_poor", E),
        int("duration.current.covered.ms", READOUT_MAX, E),
        int("duration.current.covered.green", READOUT_MAX, E),
        flag("duration.current.covered.valid", E),
        int("duration.current.uncovered.ms", READOUT_MAX, E),
        int("duration.current.uncovered.green", READOUT_MAX, E),
        flag("duration.current.uncovered.valid", E),
        int("duration.main.covered.ms", READOUT_MAX, E),
        int("duration.main.covered.green", READOUT_MAX, E),
        flag("duration.main.covered.valid", E),
        int("duration.main.uncovered.ms", READOUT_MAX, E),
        int("duration.main.uncovered.green", READOUT_MAX, E),
        flag("duration.main.uncovered.valid", E),
        int("duration.min.covered.ms", READOUT_MAX, E),
        int("duration.min.covered.green", READOUT_MAX, E),
        flag("duration.min.covered.valid", E),
        int("duration.min.uncovered.ms", READOUT_MAX, E),
        int("duration.min.uncovered.green", READOUT_MAX, E),
        flag("duration.min.uncovered.valid", E),
        int("duration.max.covered.ms", READOUT_MAX, E),
        int("duration.max.covered.green", READOUT_MAX, E),
        flag("duration.max.covered.valid", E),
        int("duration.max.uncovered.ms", READOUT_MAX, E),
        int("duration.max.uncovered.green", READOUT_MAX, E),
        flag("duration.max.uncovered.valid", E),
        int("native.hispeed.x100", NATIVE_HISPEED_MAX, T),
        flag("native.hispeed.valid", T),
        int("native.duration.ms", READOUT_MAX, T),
        int("native.duration.green", READOUT_MAX, T),
        flag("native.duration.valid", T),
        int("native.target.green", NATIVE_TARGET_MAX, T),
        flag("native.target.valid", T),
        int("native.sudden.white", COVER_PERMILLE, T),
        int("native.lift.white", COVER_PERMILLE, T),
        int("native.hidden.white", COVER_PERMILLE, T),
        flag("native.floating", T),
        flag("bpm.change", T),
        flag("bpm.change_valid", T),
        Field {
            name: "chart.level",
            ty: FieldTy::Int {
                lo: -i32::MAX,
                hi: READOUT_MAX,
            },
            export: T,
        },
        flag("chart.level_valid", T),
        flag("autoplay", T),
        Field {
            name: "judge.recent_ms",
            ty: FieldTy::Int {
                lo: -READOUT_MAX,
                hi: READOUT_MAX,
            },
            export: T,
        },
        flag("judge.recent_imperfect", T),
        int("judge.lane.0", LANE_JUDGE_MAX, T),
        int("judge.lane.1", LANE_JUDGE_MAX, T),
        int("judge.lane.2", LANE_JUDGE_MAX, T),
        int("judge.lane.3", LANE_JUDGE_MAX, T),
        int("judge.lane.4", LANE_JUDGE_MAX, T),
        int("judge.lane.5", LANE_JUDGE_MAX, T),
        int("judge.lane.6", LANE_JUDGE_MAX, T),
        int("judge.lane.7", LANE_JUDGE_MAX, T),
        int("time.progress_ppm", PROGRESS_FULL, T),
        int("chart.difficulty", DIFFICULTY_MAX, T),
        flag("chart.difficulty_valid", T),
        int("chart.total", READOUT_MAX, T),
        flag("chart.total_valid", T),
        flag("chart.bga", T),
        flag("chart.bga_valid", T),
        int("chart.judge_class", JUDGE_CLASS_MAX, T),
        flag("chart.judge_class_valid", T),
        Field {
            name: "point",
            ty: FieldTy::Int {
                lo: i32::MIN,
                hi: i32::MAX,
            },
            export: E,
        },
        flag("chart.stagefile", T),
        flag("chart.backbmp", T),
        count("best.ex", E),
        count("target.ex", E),
        diff("best.diff"),
        diff("target.diff"),
        rate("best.rate_bp"),
        rate("target.rate_bp"),
        flag("best.valid", T),
        int("best.rate_ppm", i32::MAX, T),
        flag("best.reached", T),
        flag("target.reached", T),
        flag("rank.current.0", E),
        flag("rank.current.1", E),
        flag("rank.current.2", E),
        flag("rank.current.3", E),
        flag("rank.current.4", E),
        flag("rank.current.5", E),
        flag("rank.current.6", E),
        flag("rank.current.7", E),
        flag("rank.whole.0", E),
        flag("rank.whole.1", E),
        flag("rank.whole.2", E),
        flag("rank.whole.3", E),
        flag("rank.whole.4", E),
        flag("rank.whole.5", E),
        flag("rank.whole.6", E),
        flag("rank.whole.7", E),
        Field {
            name: "display_offset.ms",
            ty: FieldTy::Int {
                lo: -READOUT_MAX,
                hi: READOUT_MAX,
            },
            export: T,
        },
        int("settings.fix_hispeed", FIX_HISPEED_MAX, T),
        int("app.fps", FPS_MAX, T),
        int("clock.year", YEAR_MAX, T),
        int("clock.month", 12, T),
        int("clock.day", 31, T),
        int("clock.hour", 23, T),
        int("clock.minute", 59, T),
        int("clock.second", 59, T),
        int("app.uptime_h", i32::MAX, T),
        int("app.uptime_m", 59, T),
        int("app.uptime_s", 59, T),
        int("chart.main_bpm", READOUT_MAX, T),
        flag("chart.main_bpm_valid", T),
        int("chart.length_ms", i32::MAX, T),
        count("chart.notes", T),
        int("lane_option", LANE_OPTION_MAX, T),
        flag("replay", T),
    ],
    timers: &[
        timer("ready", E),
        timer("play", E),
        timer("failed", E),
        timer("last_note", E),
        timer("full_combo", E),
        timer("gauge_max", E),
        timer("beat", E),
        timer("judge", E),
        timer("judge.perfect", E),
        timer("judge.great", E),
        timer("judge.good", E),
        timer("judge.bad", E),
        timer("judge.poor", E),
        timer("judge.empty_poor", T),
        timer("combo.up", E),
        timer("press.0", E),
        timer("press.1", E),
        timer("press.2", E),
        timer("press.3", E),
        timer("press.4", E),
        timer("press.5", E),
        timer("press.6", E),
        timer("press.7", E),
        timer("release.0", E),
        timer("release.1", E),
        timer("release.2", E),
        timer("release.3", E),
        timer("release.4", E),
        timer("release.5", E),
        timer("release.6", E),
        timer("release.7", E),
        timer("bomb.0", E),
        timer("bomb.1", E),
        timer("bomb.2", E),
        timer("bomb.3", E),
        timer("bomb.4", E),
        timer("bomb.5", E),
        timer("bomb.6", E),
        timer("bomb.7", E),
        timer("hold.0", E),
        timer("hold.1", E),
        timer("hold.2", E),
        timer("hold.3", E),
        timer("hold.4", E),
        timer("hold.5", E),
        timer("hold.6", E),
        timer("hold.7", E),
        timer("mine.0", T),
        timer("mine.1", T),
        timer("mine.2", T),
        timer("mine.3", T),
        timer("mine.4", T),
        timer("mine.5", T),
        timer("mine.6", T),
        timer("mine.7", T),
        timer("hcn_active.0", E),
        timer("hcn_active.1", E),
        timer("hcn_active.2", E),
        timer("hcn_active.3", E),
        timer("hcn_active.4", E),
        timer("hcn_active.5", E),
        timer("hcn_active.6", E),
        timer("hcn_active.7", E),
        timer("hcn_damage.0", E),
        timer("hcn_damage.1", E),
        timer("hcn_damage.2", E),
        timer("hcn_damage.3", E),
        timer("hcn_damage.4", E),
        timer("hcn_damage.5", E),
        timer("hcn_damage.6", E),
        timer("hcn_damage.7", E),
        timer("loading", E),
        timer("screen", E),
        timer("rhythm", E),
        timer("fadeout", E),
    ],
    enums: &[EnumDef {
        name: "gauge_kind",
        variants: &["assist_easy", "easy", "normal", "hard", "ex_hard", "hazard"],
    }],
};

pub mod field {
    crate::slot::slots! {
        field(super::PLAY.fields);
        COMBO = "combo",
        MAX_COMBO = "max_combo",
        EX_SCORE = "ex_score",
        BP = "bp",
        COUNT_PERFECT = "count.perfect",
        COUNT_GREAT = "count.great",
        COUNT_GOOD = "count.good",
        COUNT_BAD = "count.bad",
        COUNT_POOR = "count.poor",
        COUNT_EMPTY_POOR = "count.empty_poor",
        NOTES = "notes",
        GAUGE = "gauge",
        LOAD_PERCENT = "load.percent",
        RATE_CURRENT_BP = "rate.current_bp",
        RATE_WHOLE_BP = "rate.whole_bp",
        GAUGE_KIND = "gauge.kind",
        GAUGE_VALID = "gauge.valid",
        BPM_CURRENT_X100 = "bpm.current_x100",
        BPM_MIN_X100 = "bpm.min_x100",
        BPM_MAX_X100 = "bpm.max_x100",
        BPM_CURRENT_VALID = "bpm.current_valid",
        BPM_RANGE_VALID = "bpm.range_valid",
        TIME_REMAINING_S = "time.remaining_s",
        TIME_ELAPSED_S = "time.elapsed_s",
        COVER_PERMILLE = "cover.permille",
        LIFT_PERMILLE = "lift.permille",
        HIDDEN_PERMILLE = "hidden.permille",
        COVER_ABSOLUTE_PERMILLE = "cover.absolute_permille",
        COVER_ENABLED = "cover.enabled",
        LIFT_ENABLED = "lift.enabled",
        HIDDEN_ENABLED = "hidden.enabled",
        COVER_ADJUSTING = "cover.adjusting",
        HISPEED_X100 = "hispeed.x100",
        HISPEED_VALID = "hispeed.valid",
        DURATION_MS = "duration.ms",
        DURATION_GREEN = "duration.green",
        DURATION_VALID = "duration.valid",
        COUNT_FAST = "count.fast",
        COUNT_SLOW = "count.slow",
        COUNT_EARLY_PERFECT = "count.early.perfect",
        COUNT_LATE_PERFECT = "count.late.perfect",
        COUNT_EARLY_GREAT = "count.early.great",
        COUNT_LATE_GREAT = "count.late.great",
        COUNT_EARLY_GOOD = "count.early.good",
        COUNT_LATE_GOOD = "count.late.good",
        COUNT_EARLY_BAD = "count.early.bad",
        COUNT_LATE_BAD = "count.late.bad",
        COUNT_EARLY_POOR = "count.early.poor",
        COUNT_LATE_POOR = "count.late.poor",
        COUNT_EARLY_EMPTY_POOR = "count.early.empty_poor",
        COUNT_LATE_EMPTY_POOR = "count.late.empty_poor",
        NATIVE_HISPEED_X100 = "native.hispeed.x100",
        NATIVE_HISPEED_VALID = "native.hispeed.valid",
        NATIVE_DURATION_MS = "native.duration.ms",
        NATIVE_DURATION_GREEN = "native.duration.green",
        NATIVE_DURATION_VALID = "native.duration.valid",
        NATIVE_TARGET_GREEN = "native.target.green",
        NATIVE_TARGET_VALID = "native.target.valid",
        NATIVE_SUDDEN_WHITE = "native.sudden.white",
        NATIVE_LIFT_WHITE = "native.lift.white",
        NATIVE_HIDDEN_WHITE = "native.hidden.white",
        NATIVE_FLOATING = "native.floating",
        BPM_CHANGE = "bpm.change",
        BPM_CHANGE_VALID = "bpm.change_valid",
        CHART_LEVEL = "chart.level",
        CHART_LEVEL_VALID = "chart.level_valid",
        AUTOPLAY = "autoplay",
        JUDGE_RECENT_MS = "judge.recent_ms",
        JUDGE_RECENT_IMPERFECT = "judge.recent_imperfect",
        TIME_PROGRESS_PPM = "time.progress_ppm",
        CHART_DIFFICULTY = "chart.difficulty",
        CHART_DIFFICULTY_VALID = "chart.difficulty_valid",
        CHART_TOTAL = "chart.total",
        CHART_TOTAL_VALID = "chart.total_valid",
        CHART_BGA = "chart.bga",
        CHART_BGA_VALID = "chart.bga_valid",
        CHART_JUDGE_CLASS = "chart.judge_class",
        CHART_JUDGE_CLASS_VALID = "chart.judge_class_valid",
        POINT = "point",
        CHART_STAGEFILE = "chart.stagefile",
        CHART_BACKBMP = "chart.backbmp",
        BEST_EX = "best.ex",
        TARGET_EX = "target.ex",
        BEST_DIFF = "best.diff",
        TARGET_DIFF = "target.diff",
        BEST_RATE_BP = "best.rate_bp",
        TARGET_RATE_BP = "target.rate_bp",
        BEST_VALID = "best.valid",
        BEST_RATE_PPM = "best.rate_ppm",
        BEST_REACHED = "best.reached",
        TARGET_REACHED = "target.reached",
        DISPLAY_OFFSET_MS = "display_offset.ms",
        SETTINGS_FIX_HISPEED = "settings.fix_hispeed",
        APP_FPS = "app.fps",
        CLOCK_YEAR = "clock.year",
        APP_UPTIME_H = "app.uptime_h",
        APP_UPTIME_M = "app.uptime_m",
        APP_UPTIME_S = "app.uptime_s",
        CHART_MAIN_BPM = "chart.main_bpm",
        CHART_MAIN_BPM_VALID = "chart.main_bpm_valid",
        CHART_LENGTH_MS = "chart.length_ms",
        CHART_NOTES = "chart.notes",
        LANE_OPTION = "lane_option",
        REPLAY = "replay",
    }

    use crate::slot::{Run, field_numbered_run, field_run};

    const fn run(prefix: &str) -> Run {
        field_run(super::PLAY.fields, prefix)
    }

    const fn numbered(prefix: &str) -> Run {
        field_numbered_run(super::PLAY.fields, prefix)
    }

    const DURATION_RUNS: [Run; 4] = [
        run("duration.current."),
        run("duration.main."),
        run("duration.min."),
        run("duration.max."),
    ];
    const RANK_CURRENT_RUN: Run = numbered("rank.current.");
    const RANK_WHOLE_RUN: Run = numbered("rank.whole.");
    const JUDGE_LANE_RUN: Run = numbered("judge.lane.");

    pub const DURATION_VARIANTS: u16 = DURATION_RUNS[0].start;
    pub const JUDGE_LANES: u16 = JUDGE_LANE_RUN.start;
    pub const RANK_CURRENT: u16 = RANK_CURRENT_RUN.start;
    pub const RANK_WHOLE: u16 = RANK_WHOLE_RUN.start;
    pub const COUNT: usize = super::PLAY.fields.len();

    const _: () = {
        let (mut runs, mut start) = (DURATION_RUNS.as_slice(), DURATION_VARIANTS);
        while let Some((r, rest)) = runs.split_first() {
            assert!(r.start == start && r.len == 6);
            (runs, start) = (rest, start + r.len);
        }
        assert!(RANK_CURRENT_RUN.len as usize == super::RANK_TWENTY_SEVENTHS.len());
        assert!(RANK_WHOLE_RUN.len as usize == super::RANK_TWENTY_SEVENTHS.len());
        assert!(JUDGE_LANE_RUN.len as usize == bms_model::LANE_COUNT);
    };

    #[must_use]
    pub const fn rank_current(k: u16) -> u16 {
        RANK_CURRENT + k
    }

    #[must_use]
    pub const fn rank_whole(k: u16) -> u16 {
        RANK_WHOLE + k
    }

    #[must_use]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "`Lane::index` is below LANE_COUNT (8)"
    )]
    pub const fn lane_judge(lane: bms_model::Lane) -> u16 {
        JUDGE_LANES + lane.index() as u16
    }

    #[must_use]
    pub const fn duration_variant(tempo: u16, covered: bool) -> u16 {
        DURATION_VARIANTS + 3 * (2 * tempo + if covered { 0 } else { 1 })
    }
}

pub mod timer {
    crate::slot::slots! {
        timer(super::PLAY.timers);
        READY = "ready",
        PLAY = "play",
        FAILED = "failed",
        LAST_NOTE = "last_note",
        FULL_COMBO = "full_combo",
        GAUGE_MAX = "gauge_max",
        BEAT = "beat",
        JUDGE = "judge",
        JUDGE_PERFECT = "judge.perfect",
        JUDGE_EMPTY_POOR = "judge.empty_poor",
        COMBO_UP = "combo.up",
        LOADING = "loading",
        SCREEN = "screen",
        RHYTHM = "rhythm",
        FADEOUT = "fadeout",
    }

    use crate::slot::{Run, timer_count, timer_numbered_run, timer_run};

    const fn run(prefix: &str) -> Run {
        timer_run(super::PLAY.timers, prefix)
    }

    const fn numbered(prefix: &str) -> Run {
        timer_numbered_run(super::PLAY.timers, prefix)
    }

    const LANE_RUNS: [(super::LaneTimer, Run); 7] = [
        (super::LaneTimer::Press, numbered("press.")),
        (super::LaneTimer::Release, numbered("release.")),
        (super::LaneTimer::Bomb, numbered("bomb.")),
        (super::LaneTimer::Hold, numbered("hold.")),
        (super::LaneTimer::Mine, numbered("mine.")),
        (super::LaneTimer::HcnActive, numbered("hcn_active.")),
        (super::LaneTimer::HcnDamage, numbered("hcn_damage.")),
    ];
    const GRADE_RUN: Run = run("judge.");

    const fn grade_name(grade: super::Grade) -> &'static str {
        match grade {
            super::Grade::Perfect => "judge.perfect",
            super::Grade::Great => "judge.great",
            super::Grade::Good => "judge.good",
            super::Grade::Bad => "judge.bad",
            super::Grade::Poor => "judge.poor",
            super::Grade::EmptyPoor => "judge.empty_poor",
        }
    }

    pub const LANES: u16 = LANE_RUNS[0].1.start;
    pub const BUILTIN: u16 = timer_count(super::PLAY.timers);

    const _: () = {
        let mut runs = LANE_RUNS.as_slice();
        while let Some(((kind, r), rest)) = runs.split_first() {
            assert!(r.len as usize == bms_model::LANE_COUNT);
            assert!(r.start == LANES + 8 * (*kind as u16));
            runs = rest;
        }
        assert!(GRADE_RUN.start == JUDGE_PERFECT);
        assert!(GRADE_RUN.len as usize == super::Grade::ALL.len());
        assert!(JUDGE_EMPTY_POOR + 1 == GRADE_RUN.start + GRADE_RUN.len);
        let mut grades = super::Grade::ALL.as_slice();
        while let Some((grade, rest)) = grades.split_first() {
            assert!(crate::slot::timer(super::PLAY.timers, grade_name(*grade)) == grade.timer());
            grades = rest;
        }
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grade {
    Perfect,
    Great,
    Good,
    Bad,
    Poor,
    EmptyPoor,
}

impl Grade {
    pub const ALL: [Self; 6] = [
        Self::Perfect,
        Self::Great,
        Self::Good,
        Self::Bad,
        Self::Poor,
        Self::EmptyPoor,
    ];

    #[must_use]
    pub const fn timer(self) -> u16 {
        timer::JUDGE_PERFECT + self as u16
    }

    pub(crate) const fn of(j: rules::Judgment) -> Self {
        match j {
            rules::Judgment::Perfect => Self::Perfect,
            rules::Judgment::Great => Self::Great,
            rules::Judgment::Good => Self::Good,
            rules::Judgment::Bad => Self::Bad,
            rules::Judgment::Poor => Self::Poor,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneTimer {
    Press,
    Release,
    Bomb,
    Hold,
    Mine,
    HcnActive,
    HcnDamage,
}

#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "`Lane::index` is below LANE_COUNT (8)"
)]
pub const fn lane_timer(kind: LaneTimer, lane: Lane) -> u16 {
    timer::LANES + 8 * kind as u16 + lane.index() as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_schema_is_valid() {
        assert_eq!(PLAY.check(), Ok(()));
        assert_eq!(PLAY.fields.len(), field::COUNT);
        assert_eq!(PLAY.timers.len(), usize::from(timer::BUILTIN));
    }

    #[test]
    fn gauge_kind_values_follow_the_looks() {
        let variants = PLAY
            .enums
            .get(usize::from(GAUGE_KIND_ENUM.0))
            .map(|e| e.variants);
        let names = ["assist_easy", "easy", "normal", "hard", "ex_hard", "hazard"];
        assert_eq!(variants, Some(&names[..]));
        for (i, look) in crate::GaugeLook::ALL.into_iter().enumerate() {
            assert_eq!(usize::try_from(look.schema_value()).ok(), Some(i));
            assert_eq!(look.index(), i);
        }
        assert!(matches!(
            PLAY.field("gauge.kind").map(|(_, f)| f.ty),
            Some(FieldTy::Enum(GAUGE_KIND_ENUM))
        ));
    }

    #[test]
    fn readout_fields_declare_their_ranges_and_exports() {
        assert_eq!(READOUT_MAX, 2_147_483_646);
        assert_eq!(i64::from(GREEN_MAX), i64::from(READOUT_MAX) * 3 / 5);
        let ty = |name: &str| PLAY.field(name).map(|(_, f)| (f.ty, f.export));
        let int = |hi| FieldTy::Int { lo: 0, hi };
        for (name, hi, export) in [
            ("bpm.current_x100", READOUT_MAX, T),
            ("bpm.min_x100", READOUT_MAX, T),
            ("bpm.max_x100", READOUT_MAX, T),
            ("time.remaining_s", i32::MAX, T),
            ("time.elapsed_s", i32::MAX, E),
            ("cover.permille", 1_000, E),
            ("lift.permille", 1_000, E),
            ("hidden.permille", 1_000, E),
            ("cover.absolute_permille", 1_000, E),
            ("hispeed.x100", READOUT_MAX, E),
            ("duration.ms", READOUT_MAX, E),
            ("duration.green", GREEN_MAX, E),
        ] {
            assert!(
                matches!(ty(name), Some((t, e)) if t == int(hi) && e == export),
                "{name}"
            );
        }
        for (name, export) in [
            ("bpm.current_valid", T),
            ("bpm.range_valid", T),
            ("cover.enabled", E),
            ("lift.enabled", E),
            ("hidden.enabled", E),
            ("cover.adjusting", E),
            ("hispeed.valid", E),
            ("duration.valid", E),
            ("native.hispeed.valid", T),
            ("native.duration.valid", T),
            ("native.target.valid", T),
            ("native.floating", T),
            ("bpm.change", T),
            ("bpm.change_valid", T),
        ] {
            assert!(
                matches!(ty(name), Some((FieldTy::Bool, e)) if e == export),
                "{name}"
            );
        }
        for (name, hi) in [
            ("native.hispeed.x100", 2_000),
            ("native.duration.ms", READOUT_MAX),
            ("native.duration.green", READOUT_MAX),
            ("native.target.green", 6_000),
            ("native.sudden.white", 1_000),
            ("native.lift.white", 1_000),
            ("native.hidden.white", 1_000),
        ] {
            assert!(matches!(ty(name), Some((t, T)) if t == int(hi)), "{name}");
        }
        for t in ["current", "main", "min", "max"] {
            for k in ["covered", "uncovered"] {
                for v in ["ms", "green"] {
                    let name = format!("duration.{t}.{k}.{v}");
                    assert!(
                        matches!(ty(&name), Some((t, E)) if t == int(READOUT_MAX)),
                        "{name}"
                    );
                }
                let name = format!("duration.{t}.{k}.valid");
                assert!(matches!(ty(&name), Some((FieldTy::Bool, E))), "{name}");
            }
        }
    }

    #[test]
    fn duration_variants_and_the_native_block_take_their_slots() {
        let slot = |name: &str| PLAY.field(name).map(|(s, _)| s);
        for (t, tempo) in ["current", "main", "min", "max"].into_iter().enumerate() {
            for (k, cover) in ["covered", "uncovered"].into_iter().enumerate() {
                let t16 = u16::try_from(t).unwrap();
                let k16 = u16::try_from(k).unwrap();
                let first = 51 + 3 * (2 * t16 + k16);
                assert_eq!(field::duration_variant(t16, k == 0), first);
                for (i, v) in ["ms", "green", "valid"].into_iter().enumerate() {
                    let name = format!("duration.{tempo}.{cover}.{v}");
                    assert_eq!(
                        slot(&name),
                        Some(first + u16::try_from(i).unwrap()),
                        "{name}"
                    );
                }
            }
        }
        let native = [
            ("native.hispeed.x100", field::NATIVE_HISPEED_X100),
            ("native.hispeed.valid", field::NATIVE_HISPEED_VALID),
            ("native.duration.ms", field::NATIVE_DURATION_MS),
            ("native.duration.green", field::NATIVE_DURATION_GREEN),
            ("native.duration.valid", field::NATIVE_DURATION_VALID),
            ("native.target.green", field::NATIVE_TARGET_GREEN),
            ("native.target.valid", field::NATIVE_TARGET_VALID),
            ("native.sudden.white", field::NATIVE_SUDDEN_WHITE),
            ("native.lift.white", field::NATIVE_LIFT_WHITE),
            ("native.hidden.white", field::NATIVE_HIDDEN_WHITE),
            ("native.floating", field::NATIVE_FLOATING),
        ];
        for (i, (name, s)) in native.into_iter().enumerate() {
            assert_eq!(usize::from(s), 75 + i, "{name}");
            assert_eq!(slot(name), Some(s), "{name}");
        }
        assert_eq!(field::BPM_CHANGE, 86);
        assert_eq!(slot("bpm.change"), Some(86));
        assert_eq!(field::BPM_CHANGE_VALID, 87);
        assert_eq!(slot("bpm.change_valid"), Some(87));
        assert_eq!(slot("chart.level"), Some(field::CHART_LEVEL));
        assert_eq!(slot("chart.level_valid"), Some(field::CHART_LEVEL_VALID));
        assert_eq!(slot("autoplay"), Some(field::AUTOPLAY));
        assert_eq!(slot("judge.recent_ms"), Some(field::JUDGE_RECENT_MS));
        assert_eq!(
            slot("judge.recent_imperfect"),
            Some(field::JUDGE_RECENT_IMPERFECT)
        );
        for lane in Lane::all() {
            let name = format!("judge.lane.{}", lane.index());
            assert_eq!(slot(&name), Some(field::lane_judge(lane)), "{name}");
            assert_eq!(
                PLAY.field(&name).map(|(_, f)| (f.ty, f.export)),
                Some((FieldTy::Int { lo: 0, hi: 11 }, T)),
                "{name}"
            );
        }
        assert_eq!(field::lane_judge(Lane::SCRATCH), 93);
        assert_eq!(slot("time.progress_ppm"), Some(field::TIME_PROGRESS_PPM));
        assert_eq!(
            PLAY.field("time.progress_ppm")
                .map(|(_, f)| (f.ty, f.export)),
            Some((
                FieldTy::Int {
                    lo: 0,
                    hi: 1_000_000
                },
                T
            ))
        );
        let chart = [
            ("chart.difficulty", field::CHART_DIFFICULTY, Some(5)),
            (
                "chart.difficulty_valid",
                field::CHART_DIFFICULTY_VALID,
                None,
            ),
            ("chart.total", field::CHART_TOTAL, Some(i32::MAX - 1)),
            ("chart.total_valid", field::CHART_TOTAL_VALID, None),
            ("chart.bga", field::CHART_BGA, None),
            ("chart.bga_valid", field::CHART_BGA_VALID, None),
            ("chart.judge_class", field::CHART_JUDGE_CLASS, Some(4)),
            (
                "chart.judge_class_valid",
                field::CHART_JUDGE_CLASS_VALID,
                None,
            ),
        ];
        for (i, (name, s, hi)) in chart.into_iter().enumerate() {
            assert_eq!(usize::from(s), 102 + i, "{name}");
            assert_eq!(slot(name), Some(s), "{name}");
            let ty = hi.map_or(FieldTy::Bool, |hi| FieldTy::Int { lo: 0, hi });
            assert_eq!(
                PLAY.field(name).map(|(_, f)| (f.ty, f.export)),
                Some((ty, T)),
                "{name}"
            );
        }
        assert_eq!(slot("point"), Some(field::POINT));
        assert_eq!(
            PLAY.field("point").map(|(_, f)| (f.ty, f.export)),
            Some((
                FieldTy::Int {
                    lo: i32::MIN,
                    hi: i32::MAX
                },
                E
            ))
        );
        for (name, s) in [
            ("chart.stagefile", field::CHART_STAGEFILE),
            ("chart.backbmp", field::CHART_BACKBMP),
        ] {
            assert_eq!(slot(name), Some(s), "{name}");
            assert_eq!(
                PLAY.field(name).map(|(_, f)| (f.ty, f.export)),
                Some((FieldTy::Bool, T)),
                "{name}"
            );
        }
        assert_eq!(field::CHART_STAGEFILE, field::POINT + 1);
        let int = |lo, hi| FieldTy::Int { lo, hi };
        let score = [
            ("best.ex", field::BEST_EX, int(0, MAX_COUNT), E),
            ("target.ex", field::TARGET_EX, int(0, MAX_COUNT), E),
            ("best.diff", field::BEST_DIFF, int(-MAX_COUNT, MAX_COUNT), E),
            (
                "target.diff",
                field::TARGET_DIFF,
                int(-MAX_COUNT, MAX_COUNT),
                E,
            ),
            ("best.rate_bp", field::BEST_RATE_BP, int(0, i32::MAX), E),
            ("target.rate_bp", field::TARGET_RATE_BP, int(0, i32::MAX), E),
            ("best.valid", field::BEST_VALID, FieldTy::Bool, T),
            ("best.rate_ppm", field::BEST_RATE_PPM, int(0, i32::MAX), T),
            ("best.reached", field::BEST_REACHED, FieldTy::Bool, T),
            ("target.reached", field::TARGET_REACHED, FieldTy::Bool, T),
        ];
        for (i, (name, s, ty, export)) in score.into_iter().enumerate() {
            assert_eq!(usize::from(s), 113 + i, "{name}");
            assert_eq!(slot(name), Some(s), "{name}");
            assert_eq!(
                PLAY.field(name).map(|(_, f)| (f.ty, f.export)),
                Some((ty, export)),
                "{name}"
            );
        }
        for k in 0..8_u16 {
            for (kind, s, first) in [
                ("current", field::rank_current(k), 123),
                ("whole", field::rank_whole(k), 131),
            ] {
                let name = format!("rank.{kind}.{k}");
                assert_eq!(s, first + k, "{name}");
                assert_eq!(slot(&name), Some(s), "{name}");
                assert_eq!(
                    PLAY.field(&name).map(|(_, f)| (f.ty, f.export)),
                    Some((FieldTy::Bool, E)),
                    "{name}"
                );
            }
        }
        assert_eq!(slot("display_offset.ms"), Some(field::DISPLAY_OFFSET_MS));
        assert_eq!(
            PLAY.field("display_offset.ms")
                .map(|(_, f)| (f.ty, f.export)),
            Some((
                FieldTy::Int {
                    lo: -READOUT_MAX,
                    hi: READOUT_MAX
                },
                T
            ))
        );
        assert_eq!(
            slot("settings.fix_hispeed"),
            Some(field::SETTINGS_FIX_HISPEED)
        );
        assert_eq!(
            PLAY.field("settings.fix_hispeed")
                .map(|(_, f)| (f.ty, f.export)),
            Some((FieldTy::Int { lo: 0, hi: 4 }, T))
        );
        let app = [
            ("app.fps", field::APP_FPS, 1_024),
            ("clock.year", field::CLOCK_YEAR, 30_827),
            ("clock.month", field::CLOCK_YEAR + 1, 12),
            ("clock.day", field::CLOCK_YEAR + 2, 31),
            ("clock.hour", field::CLOCK_YEAR + 3, 23),
            ("clock.minute", field::CLOCK_YEAR + 4, 59),
            ("clock.second", field::CLOCK_YEAR + 5, 59),
            ("app.uptime_h", field::APP_UPTIME_H, i32::MAX),
            ("app.uptime_m", field::APP_UPTIME_M, 59),
            ("app.uptime_s", field::APP_UPTIME_S, 59),
        ];
        for (name, s, hi) in app {
            assert_eq!(slot(name), Some(s), "{name}");
            assert_eq!(
                PLAY.field(name).map(|(_, f)| (f.ty, f.export)),
                Some((FieldTy::Int { lo: 0, hi }, T)),
                "{name}"
            );
        }
        assert_eq!(slot("chart.main_bpm"), Some(field::CHART_MAIN_BPM));
        assert_eq!(
            PLAY.field("chart.main_bpm").map(|(_, f)| (f.ty, f.export)),
            Some((
                FieldTy::Int {
                    lo: 0,
                    hi: READOUT_MAX
                },
                T
            ))
        );
        assert_eq!(
            slot("chart.main_bpm_valid"),
            Some(field::CHART_MAIN_BPM_VALID)
        );
        assert_eq!(
            PLAY.field("chart.main_bpm_valid")
                .map(|(_, f)| (f.ty, f.export)),
            Some((FieldTy::Bool, T))
        );
        assert_eq!(slot("chart.length_ms"), Some(field::CHART_LENGTH_MS));
        assert_eq!(field::CHART_LENGTH_MS, 153);
        assert_eq!(
            PLAY.field("chart.length_ms").map(|(_, f)| (f.ty, f.export)),
            Some((
                FieldTy::Int {
                    lo: 0,
                    hi: i32::MAX
                },
                T
            ))
        );
        assert_eq!(slot("chart.notes"), Some(field::CHART_NOTES));
        assert_eq!(field::CHART_NOTES, 154);
        assert_eq!(
            PLAY.field("chart.notes").map(|(_, f)| (f.ty, f.export)),
            Some((
                FieldTy::Int {
                    lo: 0,
                    hi: MAX_COUNT
                },
                T
            ))
        );
        assert_eq!(slot("lane_option"), Some(field::LANE_OPTION));
        assert_eq!(
            PLAY.field("lane_option").map(|(_, f)| (f.ty, f.export)),
            Some((FieldTy::Int { lo: 0, hi: 4 }, T))
        );
        assert_eq!(slot("replay"), Some(field::REPLAY));
        assert_eq!(field::COUNT, 157);
    }
}
