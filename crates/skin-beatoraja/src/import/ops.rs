//! Draw conditions: numeric ops and boolean properties.
//!
//! A numeric op names a built-in boolean property or a declared option
//! item (`SkinObject.java:282-299` at `0.8.9`): the built-in wins, a
//! negative id negates it (`BooleanPropertyFactory.java:40-68`). Declared
//! items fold to constants (`Skin.java:214-226`). An id that is neither
//! is never drawn, for either sign.

use std::collections::BTreeMap;

use skin_model::ScreenKind;

use super::Bga;
use super::selection::profile::{self, Class, SelOption};

/// The ids `BooleanPropertyFactory.getBooleanProperty(int)` knows, with
/// their names (`BooleanPropertyFactory.java:349-~720`, the `BooleanType`
/// entries), sorted by id. The practice-item patterns
/// ([`PRACTICE_ITEM`], [`PRACTICE_ITEM_SELECTED`]) are apart.
pub(crate) const KNOWN_BOOLEAN_IDS: &[(i32, &str)] = &[
    (1, "select_folderbar"),
    (2, "select_somgbar"),
    (3, "select_coursebar"),
    (5, "playablebar"),
    (21, "select_panel1"),
    (22, "select_panel2"),
    (23, "select_panel3"),
    (32, "autoplay_off"),
    (33, "autoplay_on"),
    (40, "bgaoff"),
    (41, "bgaon"),
    (42, "gauge_groove"),
    (43, "gauge_hard"),
    (50, "ir_offline"),
    (51, "ir_online"),
    (60, "disable_save_score"),
    (61, "enable_save_score"),
    (62, "no_save_clear"),
    (80, "now_loading"),
    (81, "loaded"),
    (82, "replay_off"),
    (84, "replay_playing"),
    (90, "result_clear"),
    (91, "result_fail"),
    (100, "select_bar_not_played"),
    (101, "select_bar_failed"),
    (102, "select_bar_easy"),
    (103, "select_bar_normal"),
    (104, "select_bar_hard"),
    (105, "select_bar_fullcombo"),
    (118, "trophy_gauge_normal"),
    (119, "trophy_gauge_hard"),
    (121, "trophy_gauge_easy"),
    (125, "trophy_gauge_exhard"),
    (126, "trophy_option_normal"),
    (127, "trophy_option_mirror"),
    (128, "trophy_option_random"),
    (129, "trophy_option_srandom"),
    (130, "trophy_option_hrandom"),
    (131, "trophy_option_allscr"),
    (150, "chart_difficulty_0"),
    (151, "chart_difficulty_1"),
    (152, "chart_difficulty_2"),
    (153, "chart_difficulty_3"),
    (154, "chart_difficulty_4"),
    (155, "chart_difficulty_5"),
    (160, "chart_7key"),
    (161, "chart_5key"),
    (162, "chart_14key"),
    (163, "chart_10key"),
    (164, "chart_9key"),
    (170, "song_no_bga"),
    (171, "song_bga"),
    (172, "chart_no_ln"),
    (173, "chart_ln"),
    (174, "song_no_text"),
    (175, "song_text"),
    (176, "chart_no_bpmchange"),
    (177, "chart_bpmchange"),
    (178, "chart_no_randomsequence"),
    (179, "chart_randomsequence"),
    (180, "chart_judge_veryhard"),
    (181, "chart_judge_hard"),
    (182, "chart_judge_normal"),
    (183, "chart_judge_easy"),
    (184, "chart_judge_veryeasy"),
    (190, "no_stagefile"),
    (191, "stagefile"),
    (192, "no_banner"),
    (193, "banner"),
    (194, "no_backbmp"),
    (195, "backbmp"),
    (196, "replaydata_no_1"),
    (197, "replaydata_exist_1"),
    (198, "replaydata_saved_1"),
    (200, "rank_1p_aaa"),
    (201, "rank_1p_aa"),
    (202, "rank_1p_a"),
    (203, "rank_1p_b"),
    (204, "rank_1p_c"),
    (205, "rank_1p_d"),
    (206, "rank_1p_e"),
    (207, "rank_1p_f"),
    (220, "rank_aaa"),
    (221, "rank_aa"),
    (222, "rank_a"),
    (223, "rank_b"),
    (224, "rank_c"),
    (225, "rank_d"),
    (226, "rank_e"),
    (227, "rank_f"),
    (230, "gauge_1p_0_10"),
    (231, "gauge_1p_10_20"),
    (232, "gauge_1p_20_30"),
    (233, "gauge_1p_30_40"),
    (234, "gauge_1p_40_50"),
    (235, "gauge_1p_50_60"),
    (236, "gauge_1p_60_70"),
    (237, "gauge_1p_70_80"),
    (238, "gauge_1p_80_90"),
    (239, "gauge_1p_90_100"),
    (240, "gauge_1p_100"),
    (241, "judge_1p_perfect"),
    (261, "judge_2p_perfect"),
    (270, "lanecover1_changing"),
    (271, "lanecover1_on"),
    (272, "lift1_on"),
    (273, "hidden1_on"),
    (280, "course_stage1"),
    (281, "course_stage2"),
    (282, "course_stage3"),
    (283, "course_stage4"),
    (289, "course_stage_final"),
    (290, "mode_course"),
    (300, "rank_result_1p_aaa"),
    (301, "rank_result_1p_aa"),
    (302, "rank_result_1p_a"),
    (303, "rank_result_1p_b"),
    (304, "rank_result_1p_c"),
    (305, "rank_result_1p_d"),
    (306, "rank_result_1p_e"),
    (307, "rank_result_1p_f"),
    (320, "rank_best_1p_aaa"),
    (321, "rank_best_1p_aa"),
    (322, "rank_best_1p_a"),
    (323, "rank_best_1p_b"),
    (324, "rank_best_1p_c"),
    (325, "rank_best_1p_d"),
    (326, "rank_best_1p_e"),
    (327, "rank_best_1p_f"),
    (330, "update_score"),
    (331, "update_maxcombo"),
    (332, "update_misscount"),
    (335, "update_scorerank"),
    (336, "update_target"),
    (340, "rank_now_1p_aaa"),
    (341, "rank_now_1p_aa"),
    (342, "rank_now_1p_a"),
    (343, "rank_now_1p_b"),
    (344, "rank_now_1p_c"),
    (345, "rank_now_1p_d"),
    (346, "rank_now_1p_e"),
    (347, "rank_now_1p_f"),
    (352, "result_1pwin"),
    (353, "result_2pwin"),
    (354, "result_draw"),
    (361, "judge_3p_perfect"),
    (400, "constant"),
    (603, "ir_no_player"),
    (604, "ir_failed"),
    (606, "ir_waiting"),
    (608, "ir_busy"),
    (624, "not_compare_rival"),
    (625, "compare_rival"),
    (1002, "course_class"),
    (1003, "course_mirror"),
    (1004, "course_random"),
    (1005, "course_nospeed"),
    (1006, "course_nogood"),
    (1007, "course_nogreat"),
    (1008, "table_song"),
    (1010, "course_gauge_lr2"),
    (1011, "course_gauge_5keys"),
    (1012, "course_gauge_7keys"),
    (1013, "course_gauge_9keys"),
    (1014, "course_gauge_24keys"),
    (1015, "course_ln"),
    (1016, "course_cn"),
    (1017, "course_hcn"),
    (1030, "randomselectbar"),
    (1031, "randomcoursebar"),
    (1046, "gauge_ex"),
    (1080, "state_practice"),
    (1100, "select_bar_assist_easy"),
    (1101, "select_bar_light_assist_easy"),
    (1102, "select_bar_exhard"),
    (1103, "select_bar_perfect"),
    (1104, "select_bar_max"),
    (1128, "trophy_option_rrandom"),
    (1129, "trophy_option_spiral"),
    (1130, "trophy_option_exrandom"),
    (1131, "trophy_option_exsrandom"),
    (1160, "chart_24key"),
    (1161, "chart_48key"),
    (1177, "chart_bpmstop"),
    (1196, "replaydata_no_2"),
    (1197, "replaydata_exist_2"),
    (1198, "replaydata_saved_2"),
    (1199, "replaydata_no_3"),
    (1200, "replaydata_exist_3"),
    (1201, "replaydata_saved_3"),
    (1202, "replaydata_no_4"),
    (1203, "replaydata_exist_4"),
    (1204, "replaydata_saved_4"),
    (1205, "select_replaydata_1"),
    (1206, "select_replaydata_2"),
    (1207, "select_replaydata_3"),
    (1208, "select_replaydata_4"),
    (1240, "border_or_more_1p"),
    (1242, "judge_1p_early"),
    (1243, "judge_1p_late"),
    (1262, "judge_2p_early"),
    (1263, "judge_2p_late"),
    (1330, "draw_score"),
    (1331, "draw_maxcombo"),
    (1332, "draw_misscount"),
    (1335, "draw_scorerank"),
    (1336, "draw_target"),
    (1362, "judge_3p_early"),
    (1363, "judge_3p_late"),
    (2241, "judge_perfect_exist"),
    (2242, "judge_great_exist"),
    (2243, "judge_good_exist"),
    (2244, "judge_bad_exist"),
    (2245, "judge_poor_exist"),
    (2246, "judge_miss_exist"),
];

/// `practice_item1`..`16` (`BooleanPropertyFactory.java:114-160`).
pub(crate) const PRACTICE_ITEM: i32 = 3_000;
/// `practice_item1_selected`..`16`.
pub(crate) const PRACTICE_ITEM_SELECTED: i32 = 3_020;
const PRACTICE_ITEMS: i32 = 16;

/// The first of the eleven gauge-range conditions, `gauge_1p_0_10`; the
/// last, 240, is a full gauge (`BooleanPropertyFactory.java:300-321`).
const GAUGE_RANGE: i32 = 230;
/// `judge_1p_perfect`: the latest judgment was a PERFECT
/// (`BooleanPropertyFactory.java:234-247`).
const JUDGE_PERFECT: i32 = 241;
/// `judge_1p_early` and `judge_1p_late` (`BooleanPropertyFactory.java:
/// 234-247`, `:543-544`): the latest judgment the recent timing takes is
/// worse than PERFECT and its timing, note time minus press in ms, above
/// or below 0; a timing of 0 holds neither.
const JUDGE_EARLY: i32 = 1_242;
const JUDGE_LATE: i32 = 1_243;
/// The shown gauge's families (`BooleanPropertyFactory.java:394-414,
/// 693-704`): `gauge_groove`, the source's gauge types up to 2;
/// `gauge_hard`, from 3; `gauge_ex`, types 0, 1, 4, 5, 7 and 8. The model
/// reads the shown gauge's look (D4): its six looks stand for the source's
/// types 0-5, and a preset's other gauges show as normal or hard.
const GAUGE_GROOVE: i32 = 42;
const GAUGE_HARD: i32 = 43;
const GAUGE_EX: i32 = 1_046;
/// The cover switches (`BooleanPropertyFactory.java:565-572`):
/// `lanecover1_changing`, the cover-adjustment mode: START or SELECT held
/// as the adjustments' snapshot reads them; `lanecover1_on`, `lift1_on`
/// and `hidden1_on`, the stored switches.
const COVER_CHANGING: i32 = 270;
/// `autoplay_off` and `autoplay_on` (`BooleanPropertyFactory.java:413-416`):
/// whether the play mode is autoplay, the attempt's.
const AUTOPLAY_OFF: i32 = 32;
const AUTOPLAY_ON: i32 = 33;
/// `mode_course` (`BooleanPropertyFactory.java:523-524`): a scene
/// constant, false, as there are no courses.
pub(crate) const COURSE_MODE: i32 = 290;
/// `judge_great_exist` to `judge_poor_exist`
/// (`BooleanPropertyFactory.java:554-561`): whether the count is above 0,
/// the POOR's the scored POORs', without empty POORs.
const GREAT_EXIST: i32 = 2_242;
const GOOD_EXIST: i32 = 2_243;
const BAD_EXIST: i32 = 2_244;
const POOR_EXIST: i32 = 2_245;
const COVER_ON: i32 = 271;
const LIFT_ON: i32 = 272;
const HIDDEN_ON: i32 = 273;
/// The chart's BPM-change conditions (`BooleanPropertyFactory.java:439-440`):
/// `chart_no_bpmchange` and `chart_bpmchange`, whether the chart's whole
/// lowest and highest BPMs (`song/SongData.java:176-177`) are equal or
/// differ, evaluated once per chart (`skin/Skin.java:199-212`). The model
/// reads the play context's exact BPM-change fact (D4).
const CHART_NO_BPM_CHANGE: i32 = 176;
const CHART_BPM_CHANGE: i32 = 177;
/// `chart_difficulty_0` to `chart_difficulty_5`
/// (`BooleanPropertyFactory.java:442-447`): the song data's difficulty, 0
/// for any outside 1 to 5 (`d <= 0 || d > 5`), as `chart.difficulty`
/// holds it; with no song data, none holds (`:262-263`).
const CHART_DIFFICULTY: i32 = 150;
/// `song_no_bga` (`BooleanPropertyFactory.java:435`): the song data has no
/// BGA, a chart with no `#BMPxx` image (`song/SongData.java:216`).
const SONG_NO_BGA: i32 = 170;
/// `song_bga` (`BooleanPropertyFactory.java:436`): it has one.
const SONG_BGA: i32 = 171;
/// `chart_judge_veryhard` to `chart_judge_veryeasy`
/// (`BooleanPropertyFactory.java:448-452`): the song data's judgment class,
/// which `chart.judge_class` holds, computed from the chart's own rank
/// (`lua::facts::JudgeClass::of_headers`), whatever rank the play preset
/// judges with; a chart in no class holds none.
const CHART_JUDGE: i32 = 180;
/// The conditions of 180 to 184 by id less 180, on the play and the
/// result screens alike: 180 under the class's validity, since an unknown
/// class reads 0.
pub(crate) const JUDGE_CLASSES: [&str; 5] = [
    "chart.judge_class_valid && chart.judge_class == 0",
    "chart.judge_class == 1",
    "chart.judge_class == 2",
    "chart.judge_class == 3",
    "chart.judge_class == 4",
];
/// `now_loading` and `loaded` (`BooleanPropertyFactory.java:426-429`), the
/// source's preload state and its complement: entering READY flips them
/// (`play/BMSPlayer.java:514`), a load's progress reaching 100 does not.
/// The loading timer runs in loading frames only.
const NOW_LOADING: i32 = 80;
const LOADED: i32 = 81;
/// `table_song` (`BooleanPropertyFactory.java:351-352`), whether the chart
/// came from a difficulty table: a scene constant, false, as there are no
/// difficulty tables and outside one the source's table name is empty
/// (`PlayerResource.java:128-129`).
pub(crate) const TABLE_SONG: i32 = 1_008;
/// `replay_off` and `replay_playing` (`BooleanPropertyFactory.java:
/// 422-423`): whether the attempt plays a replay slot back.
const REPLAY_OFF: i32 = 82;
const REPLAY_PLAYING: i32 = 84;
/// `course_stage1` to `course_stage4` and `course_stage_final`
/// (`BooleanPropertyFactory.java:521-525`): the course's stage, false, as
/// there are no courses.
const COURSE_STAGES: [i32; 5] = [280, 281, 282, 283, 289];
/// `constant` (`BooleanPropertyFactory.java:723-735`): the play
/// configuration's constant mode, false, as tapestry has none.
const CONSTANT: i32 = 400;

/// `bgaoff` and `bgaon` (`BooleanPropertyFactory.java:392-393`): the BGA
/// setting ([`Bga::shown`]), a constant of the import on every screen but
/// selection, which reads it live (`settings.bga_shown`). Static outside
/// selection (`:219`), so on play a part under the one that does not hold
/// is removed at installation.
pub(crate) const BGA_OFF: i32 = 40;
pub(crate) const BGA_ON: i32 = 41;

/// The BGA setting `bga`'s answer to built-in `id` (positive): 41 holds
/// when the BGA is shown and 40 when it is not; `None` for any other id.
pub(crate) const fn bga_setting(id: i32, bga: Bga) -> Option<bool> {
    match id {
        BGA_OFF => Some(!bga.shown()),
        BGA_ON => Some(bga.shown()),
        _ => None,
    }
}

/// Whether play's built-in `id` (positive) is a constant false: a feature
/// tapestry does not have, shown in its empty state (stage3.md §1).
pub(crate) fn play_constant_false(id: i32) -> bool {
    matches!(id, TABLE_SONG | COURSE_MODE | CONSTANT) || COURSE_STAGES.contains(&id)
}

/// A condition as the importer reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Cond {
    /// A model expression (a `bool`), and whether what it tests differs
    /// from the source's in an owner-decided way (D4).
    Expr {
        src: String,
        display_deviation: bool,
    },
    /// A built-in the model has no value for.
    Unsupported(i32),
    /// A declared option item or a scene constant, folded: whether it
    /// holds.
    Fold(bool),
    /// Neither built in nor declared: never drawn.
    Undefined(i32),
}

/// The current rate's rank bands, 200 (AAA) to 207 (F), as the play
/// computes them (`rank_1p_aaa`..`rank_1p_f`; `BooleanPropertyFactory.java:
/// 280-288`, `:587-594` at `0.8.9`).
const RANK_CURRENT: [&str; 8] = [
    "rank.current.0",
    "rank.current.1",
    "rank.current.2",
    "rank.current.3",
    "rank.current.4",
    "rank.current.5",
    "rank.current.6",
    "rank.current.7",
];

/// The ranks the whole-chart rate reached, 220 (AAA) to 227 (F)
/// (`rank_aaa`..`rank_f`, `qualifyRank`; `BooleanPropertyFactory.java:
/// 619-626`). Exact where the source compares in `f32`, as the rank timers
/// are ([`super::timer::rank_source`]).
const RANK_WHOLE: [&str; 8] = [
    "rank.whole.0",
    "rank.whole.1",
    "rank.whole.2",
    "rank.whole.3",
    "rank.whole.4",
    "rank.whole.5",
    "rank.whole.6",
    "rank.whole.7",
];

/// A built-in's model expression, described without building it.
#[derive(Clone, Copy)]
enum Body {
    /// The gauge's whole tens of percent `k`.
    Range(i32),
    Text(&'static str),
    /// The shown gauge's kind is one of these, while it has one.
    Kinds(&'static [&'static str]),
}

impl Body {
    /// Writes the expression to `out`.
    fn write(self, out: &mut String) {
        match self {
            Self::Range(k) => {
                let _ = std::fmt::Write::write_fmt(
                    out,
                    format_args!("gauge >= {} && gauge < {}", 100 * k, 100 * (k + 1)),
                );
            }
            Self::Text(s) => out.push_str(s),
            Self::Kinds(kinds) => {
                out.push_str("gauge.valid && (");
                for (i, k) in kinds.iter().enumerate() {
                    if i > 0 {
                        out.push_str(" || ");
                    }
                    out.push_str("gauge.kind == ");
                    out.push_str(k);
                }
                out.push(')');
            }
        }
    }
}

/// The model expression of supported built-in `id` (positive), and
/// whether it is D4.
fn builtin(id: i32) -> Option<(Body, bool)> {
    Some(match id {
        GAUGE_RANGE..=240 => (Body::Range(id - GAUGE_RANGE), false),
        JUDGE_PERFECT => (Body::Text("on(judge.perfect)"), false),
        JUDGE_EARLY => (
            Body::Text("judge.recent_imperfect && judge.recent_ms > 0"),
            false,
        ),
        JUDGE_LATE => (
            Body::Text("judge.recent_imperfect && judge.recent_ms < 0"),
            false,
        ),
        GAUGE_GROOVE => (Body::Kinds(&["assist_easy", "easy", "normal"]), true),
        GAUGE_HARD => (Body::Kinds(&["hard", "ex_hard", "hazard"]), true),
        GAUGE_EX => (
            Body::Kinds(&["assist_easy", "easy", "ex_hard", "hazard"]),
            true,
        ),
        NOW_LOADING => (Body::Text("on(loading)"), false),
        LOADED => (Body::Text("!on(loading)"), false),
        GREAT_EXIST => (Body::Text("count.great > 0"), false),
        GOOD_EXIST => (Body::Text("count.good > 0"), false),
        BAD_EXIST => (Body::Text("count.bad > 0"), false),
        POOR_EXIST => (Body::Text("count.early.poor + count.late.poor > 0"), false),
        AUTOPLAY_OFF => (Body::Text("!autoplay"), false),
        AUTOPLAY_ON => (Body::Text("autoplay"), false),
        REPLAY_OFF => (Body::Text("!replay"), false),
        REPLAY_PLAYING => (Body::Text("replay"), false),
        COVER_CHANGING => (Body::Text("cover.adjusting"), false),
        COVER_ON => (Body::Text("cover.enabled"), false),
        LIFT_ON => (Body::Text("lift.enabled"), false),
        HIDDEN_ON => (Body::Text("hidden.enabled"), false),
        CHART_NO_BPM_CHANGE => (Body::Text("bpm.change_valid && !bpm.change"), true),
        CHART_BPM_CHANGE => (Body::Text("bpm.change"), true),
        CHART_DIFFICULTY => (
            Body::Text("chart.difficulty_valid && chart.difficulty == 0"),
            false,
        ),
        151 => (Body::Text("chart.difficulty == 1"), false),
        152 => (Body::Text("chart.difficulty == 2"), false),
        153 => (Body::Text("chart.difficulty == 3"), false),
        154 => (Body::Text("chart.difficulty == 4"), false),
        155 => (Body::Text("chart.difficulty == 5"), false),
        SONG_NO_BGA => (Body::Text("chart.bga_valid && !chart.bga"), false),
        SONG_BGA => (Body::Text("chart.bga_valid && chart.bga"), false),
        CHART_JUDGE..=184 => (
            Body::Text(JUDGE_CLASSES.get(usize::try_from(id - CHART_JUDGE).ok()?)?),
            false,
        ),
        // The chart's own images: drawable in this installation (S10-12
        // design §5.3); unavailable while loading until they settle.
        190 => (Body::Text("!chart.stagefile"), false),
        191 => (Body::Text("chart.stagefile"), false),
        194 => (Body::Text("!chart.backbmp"), false),
        195 => (Body::Text("chart.backbmp"), false),
        200..=207 => (
            Body::Text(RANK_CURRENT.get(usize::try_from(id - 200).ok()?)?),
            false,
        ),
        220..=227 => (
            Body::Text(RANK_WHOLE.get(usize::try_from(id - 220).ok()?)?),
            false,
        ),
        _ => return None,
    })
}

/// Whether `id` (positive) is a built-in boolean property.
pub(crate) fn is_builtin(id: i32) -> bool {
    KNOWN_BOOLEAN_IDS
        .binary_search_by_key(&id, |&(i, _)| i)
        .is_ok()
        || (PRACTICE_ITEM..PRACTICE_ITEM + PRACTICE_ITEMS).contains(&id)
        || (PRACTICE_ITEM_SELECTED..PRACTICE_ITEM_SELECTED + PRACTICE_ITEMS).contains(&id)
}

/// A built-in, negated for `negative`, built in one allocation of
/// [`MAX_COND_BYTES`]. The latest judgment's PERFECT reads the judgment
/// state whichever widget draws it, where the source reads it from a
/// judge region its judge widget makes (`JudgeManager.java:129, 686`).
fn built_in_cond(id: i32, negative: bool, bga: Bga) -> Cond {
    if play_constant_false(id) {
        return Cond::Fold(negative);
    }
    if let Some(on) = bga_setting(id, bga) {
        return Cond::Fold(on != negative);
    }
    match builtin(id) {
        Some((body, display_deviation)) => {
            let mut src = String::with_capacity(MAX_COND_BYTES);
            if negative {
                src.push_str("!(");
            }
            body.write(&mut src);
            if negative {
                src.push(')');
            }
            Cond::Expr {
                src,
                display_deviation,
            }
        }
        None => Cond::Unsupported(if negative { -id } else { id }),
    }
}

/// The bytes a built-in's condition ([`numeric`]) is built in, its
/// negation included, in one allocation: what a caller charges before it
/// is built.
pub(crate) const MAX_COND_BYTES: usize = 128;

/// Numeric op `op` (non-zero): built-ins first, the BGA setting's from
/// `bga`, then the declared items `items`, each folded to whether it is
/// selected.
pub(crate) fn numeric(op: i32, items: &BTreeMap<i32, bool>, bga: Bga) -> Cond {
    let Ok(id) = i32::try_from(op.unsigned_abs()) else {
        return Cond::Undefined(op);
    };
    if is_builtin(id) {
        return built_in_cond(id, op < 0, bga);
    }
    if let Some(&on) = items.get(&id) {
        return Cond::Fold(on == (op > 0));
    }
    Cond::Undefined(op)
}

/// Numeric op `op` (non-zero) on a `kind` screen: play's [`numeric`], or
/// the selection, decision or result profile's built-ins before the
/// declared items, a built-in outside the profile unsupported.
pub(crate) fn numeric_in(kind: ScreenKind, op: i32, items: &BTreeMap<i32, bool>, bga: Bga) -> Cond {
    if kind == ScreenKind::Play {
        return numeric(op, items, bga);
    }
    let Ok(id) = i32::try_from(op.unsigned_abs()) else {
        return Cond::Undefined(op);
    };
    if is_builtin(id) {
        return profile_cond(kind, id, op < 0, bga);
    }
    if let Some(&on) = items.get(&id) {
        return Cond::Fold(on == (op > 0));
    }
    Cond::Undefined(op)
}

/// Built-in `id` of a `kind` screen's profile (selection's
/// [`profile::option`], the decision's
/// [`super::decision::profile::option`] or the result's
/// [`super::result::profile::option`]), negated for `negative`: its
/// bridge, built in one allocation of [`MAX_COND_BYTES`], or its constant
/// folded. A result option's validity
/// ([`super::result::profile::option_guard`]) is joined outside the
/// negation, so neither the option nor its negation holds on a view
/// without the value. The decision's judgment class is a load-time
/// fact; the decision schema has no field for it, so a frame condition on
/// it is unsupported. The BGA setting is `bga`'s on every screen but
/// selection, whose profile reads it live.
fn profile_cond(kind: ScreenKind, id: i32, negative: bool, bga: Bga) -> Cond {
    use super::result::profile::{self as result, ResOption};
    if kind != ScreenKind::Selection
        && let Some(on) = bga_setting(id, bga)
    {
        return Cond::Fold(on != negative);
    }
    let guard = match result::option_guard(id) {
        g if kind == ScreenKind::Result && g != "true" => Some(g),
        _ => None,
    };
    let own = |o: ResOption| match o {
        ResOption::Expr(e) => Some(SelOption::Expr(e)),
        ResOption::Constant(b) => Some(SelOption::Constant(b)),
        ResOption::JudgeClass => None,
    };
    let class = match kind {
        ScreenKind::Result => result::option(id).map(|c| c.map(own)),
        ScreenKind::Decision => super::decision::profile::option(id).map(|c| c.map(own)),
        ScreenKind::Play | ScreenKind::Selection => profile::option(id).map(|c| c.map(Some)),
    };
    match class {
        Some(Class::Bridge(Some(SelOption::Constant(on)))) => Cond::Fold(on != negative),
        Some(Class::Bridge(Some(SelOption::Expr(e)))) => {
            let mut src = String::with_capacity(MAX_COND_BYTES);
            if let Some(g) = guard {
                src.push_str(g);
                src.push_str(" && ");
            }
            let wrap = negative || guard.is_some();
            if wrap {
                src.push_str(if negative { "!(" } else { "(" });
            }
            src.push_str(e);
            if wrap {
                src.push(')');
            }
            Cond::Expr {
                src,
                display_deviation: false,
            }
        }
        _ => Cond::Unsupported(if negative { -id } else { id }),
    }
}

/// A boolean property named `name` on a `kind` screen ([`named`] through
/// [`numeric_in`]'s built-ins).
pub(crate) fn named_in(kind: ScreenKind, name: &str, bga: Bga) -> Option<Cond> {
    if kind == ScreenKind::Play {
        return named(name, bga);
    }
    let (id, negative) = resolve_name(name)?;
    Some(profile_cond(kind, id, negative, bga))
}

/// The id of boolean property `name`, without `!` prefixes.
pub(crate) fn named_id(name: &str) -> Option<i32> {
    if let Some(&(id, _)) = KNOWN_BOOLEAN_IDS.iter().find(|(_, n)| *n == name) {
        return Some(id);
    }
    let rest = name.strip_prefix("practice_item")?;
    let (digits, first) = match rest.strip_suffix("_selected") {
        Some(d) => (d, PRACTICE_ITEM_SELECTED),
        None => (rest, PRACTICE_ITEM),
    };
    let n = digits.parse::<i32>().ok()?;
    (1..=PRACTICE_ITEMS).contains(&n).then(|| first + n - 1)
}

/// The property boolean `name` wraps and whether it negates it: each
/// leading `!` negates (`BooleanPropertyFactory.java:69-99`); `None` for a
/// name the factory does not know.
pub(crate) fn resolve_name(name: &str) -> Option<(i32, bool)> {
    let mut negative = false;
    let mut rest = name;
    while let Some(r) = rest.strip_prefix('!') {
        negative = !negative;
        rest = r;
    }
    Some((named_id(rest)?, negative))
}

/// A boolean property named `name` (`getBooleanProperty(String)`,
/// `BooleanPropertyFactory.java:69-85`): each leading `!` negates; a name
/// the factory does not know is a script, `None`.
pub(crate) fn named(name: &str, bga: Bga) -> Option<Cond> {
    let (id, negative) = resolve_name(name)?;
    Some(built_in_cond(id, negative, bga))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`super::numeric`] under the default BGA setting (on).
    fn numeric(op: i32, items: &BTreeMap<i32, bool>) -> Cond {
        super::numeric(op, items, Bga::default())
    }

    /// [`super::numeric_in`] under the default BGA setting.
    fn numeric_in(kind: ScreenKind, op: i32, items: &BTreeMap<i32, bool>) -> Cond {
        super::numeric_in(kind, op, items, Bga::default())
    }

    /// [`super::named`] under the default BGA setting.
    fn named(name: &str) -> Option<Cond> {
        super::named(name, Bga::default())
    }

    /// [`super::named_in`] under the default BGA setting.
    fn named_in(kind: ScreenKind, name: &str) -> Option<Cond> {
        super::named_in(kind, name, Bga::default())
    }

    #[test]
    fn every_built_in_condition_is_built_once_within_its_bound() {
        // The whole registry, both signs: each condition is made in one
        // allocation of the bound its caller charges, never grown, so the
        // bytes materialized are the bound's.
        let none = BTreeMap::new();
        let ids = KNOWN_BOOLEAN_IDS
            .iter()
            .map(|&(id, _)| id)
            .chain(PRACTICE_ITEM..PRACTICE_ITEM + PRACTICE_ITEMS)
            .chain(PRACTICE_ITEM_SELECTED..PRACTICE_ITEM_SELECTED + PRACTICE_ITEMS);
        let mut built = 0;
        for id in ids {
            for op in [id, -id] {
                if let Cond::Expr { src, .. } = numeric(op, &none) {
                    assert!(src.len() <= MAX_COND_BYTES, "{op}: {}", src.len());
                    assert_eq!(src.capacity(), MAX_COND_BYTES, "{op}: grown or reallocated");
                    built += 1;
                }
            }
        }
        assert!(built > 0);
    }

    /// Every id of the factory's `BooleanType` entries at `0.8.9`, the
    /// `SkinProperty` constants resolved, written out apart from the
    /// table so an omission fails.
    const UPSTREAM_IDS: [i32; 216] = [
        1, 2, 3, 5, 21, 22, 23, 32, 33, 40, 41, 42, 43, 50, 51, 60, 61, 62, 80, 81, 82, 84, 90, 91,
        100, 101, 102, 103, 104, 105, 118, 119, 121, 125, 126, 127, 128, 129, 130, 131, 150, 151,
        152, 153, 154, 155, 160, 161, 162, 163, 164, 170, 171, 172, 173, 174, 175, 176, 177, 178,
        179, 180, 181, 182, 183, 184, 190, 191, 192, 193, 194, 195, 196, 197, 198, 200, 201, 202,
        203, 204, 205, 206, 207, 220, 221, 222, 223, 224, 225, 226, 227, 230, 231, 232, 233, 234,
        235, 236, 237, 238, 239, 240, 241, 261, 270, 271, 272, 273, 280, 281, 282, 283, 289, 290,
        300, 301, 302, 303, 304, 305, 306, 307, 320, 321, 322, 323, 324, 325, 326, 327, 330, 331,
        332, 335, 336, 340, 341, 342, 343, 344, 345, 346, 347, 352, 353, 354, 361, 400, 603, 604,
        606, 608, 624, 625, 1002, 1003, 1004, 1005, 1006, 1007, 1008, 1010, 1011, 1012, 1013, 1014,
        1015, 1016, 1017, 1030, 1031, 1046, 1080, 1100, 1101, 1102, 1103, 1104, 1128, 1129, 1130,
        1131, 1160, 1161, 1177, 1196, 1197, 1198, 1199, 1200, 1201, 1202, 1203, 1204, 1205, 1206,
        1207, 1208, 1240, 1242, 1243, 1262, 1263, 1330, 1331, 1332, 1335, 1336, 1362, 1363, 2241,
        2242, 2243, 2244, 2245, 2246,
    ];

    #[test]
    fn the_names_table_is_pinned() {
        let ids: Vec<i32> = KNOWN_BOOLEAN_IDS.iter().map(|&(id, _)| id).collect();
        assert_eq!(ids, UPSTREAM_IDS);
        assert!(KNOWN_BOOLEAN_IDS.windows(2).all(|w| w[0].0 < w[1].0));
        for (id, name) in [
            (230, "gauge_1p_0_10"),
            (240, "gauge_1p_100"),
            (241, "judge_1p_perfect"),
        ] {
            assert!(KNOWN_BOOLEAN_IDS.contains(&(id, name)));
        }
        assert!(is_builtin(3_015) && is_builtin(3_035));
        assert!(!is_builtin(3_016) && !is_builtin(3_036));
    }

    /// The largest condition lists the surveyed skins write fit one source:
    /// six built-in ops and a `draw` of its own, each the longest signed
    /// built-in, joined with a number's longest availability guard. A
    /// mapping long enough to break that fails here; every supported
    /// condition together need not fit, and refuses at its destination
    /// (`tests/import_ops.rs`, `every_condition_together_passes_the_source_limit`).
    #[test]
    fn the_largest_surveyed_condition_lists_fit_one_source() {
        let mut longest = 0;
        let mut supported = 0;
        for &(id, _) in KNOWN_BOOLEAN_IDS {
            for op in [id, -id] {
                if let Cond::Expr { src, .. } = numeric(op, &BTreeMap::new()) {
                    longest = longest.max(src.len());
                    supported += 1;
                }
            }
            if let (Cond::Expr { src: n, .. }, Cond::Expr { src: p, .. }) = (
                numeric(-id, &BTreeMap::new()),
                numeric(id, &BTreeMap::new()),
            ) {
                assert!(n.len() > p.len(), "{id}");
            }
        }
        assert!(supported > 0);
        // The importer's own guards, over every integer property id.
        let guard = (0..=2_000)
            .filter_map(|id| match super::super::property::int_by_id(id) {
                super::super::property::IntProp::Shown(v) => v.availability(),
                _ => None,
            })
            .map(|g| g.len() + 2 + 4)
            .max()
            .unwrap_or(0);
        assert_eq!(guard, 38);
        // Each condition parenthesized and joined by ` && `.
        let terms = 6 + 1;
        let joined = terms * (longest + 2) + (terms - 1) * 4 + guard;
        assert!(joined <= skin_model::MAX_SOURCE_BYTES, "{joined}");
    }

    fn expr(src: &str, display_deviation: bool) -> Cond {
        Cond::Expr {
            src: src.to_owned(),
            display_deviation,
        }
    }

    #[test]
    fn gauge_families_test_the_shown_kind() {
        let groove = "gauge.valid && (gauge.kind == assist_easy || gauge.kind == easy \
                      || gauge.kind == normal)";
        let hard = "gauge.valid && (gauge.kind == hard || gauge.kind == ex_hard \
                    || gauge.kind == hazard)";
        let ex = "gauge.valid && (gauge.kind == assist_easy || gauge.kind == easy \
                  || gauge.kind == ex_hard || gauge.kind == hazard)";
        let none = BTreeMap::new();
        assert_eq!(numeric(42, &none), expr(groove, true));
        assert_eq!(numeric(-42, &none), expr(&format!("!({groove})"), true));
        assert_eq!(numeric(43, &none), expr(hard, true));
        assert_eq!(
            named("!gauge_hard"),
            Some(expr(&format!("!({hard})"), true))
        );
        assert_eq!(named("!!gauge_ex"), Some(expr(ex, true)));
        assert_eq!(numeric(-1_046, &none), expr(&format!("!({ex})"), true));
        // The built-ins win over items declared with their numbers.
        let items = BTreeMap::from([(42, false), (1_046, true)]);
        assert_eq!(numeric(42, &items), expr(groove, true));
        assert_eq!(numeric(-1_046, &items), expr(&format!("!({ex})"), true));
        // Every one compiles against the play schema.
        for op in [42, -42, 43, -43, 1_046, -1_046] {
            let Cond::Expr { src, .. } = numeric(op, &none) else {
                panic!("{op}");
            };
            let scope = skin_model::Scope::new(&skin_model::PLAY);
            assert!(skin_model::compile(&src, &scope, skin_model::Ty::Bool).is_ok());
        }
        // The ranks' neighbours stay unsupported.
        for id in [300, 320, 340, 347] {
            assert_eq!(numeric(id, &none), Cond::Unsupported(id));
        }
    }

    #[test]
    fn the_replay_options_read_whether_a_slot_plays_back() {
        let none = BTreeMap::new();
        for (op, src) in [(84, "replay"), (82, "!replay"), (-84, "!(replay)")] {
            assert_eq!(numeric(op, &none), expr(src, false), "{op}");
            let scope = skin_model::Scope::new(&skin_model::PLAY);
            assert!(skin_model::compile(src, &scope, skin_model::Ty::Bool).is_ok());
        }
    }

    /// Every supported condition, each sign, joined as one destination's
    /// visibility: past the compiler's source limit.
    #[test]
    fn the_whole_union_passes_the_source_limit() {
        let mut exprs = Vec::new();
        for &(id, _) in KNOWN_BOOLEAN_IDS {
            for op in [id, -id] {
                if let Cond::Expr { src, .. } = numeric(op, &BTreeMap::new()) {
                    exprs.push(src);
                }
            }
        }
        assert_eq!(exprs.len(), 132);
        let joined: usize =
            exprs.iter().map(|e| e.len() + 2).sum::<usize>() + 4 * (exprs.len() - 1);
        assert!(joined > skin_model::MAX_SOURCE_BYTES, "{joined}");
    }

    /// The chart's metadata conditions read the `chart.*` fields, each by
    /// name too, none of them D4, and the conditions an unknown value's 0
    /// would hold are guarded by its validity, 171 (`song_bga`) among them.
    #[test]
    fn chart_metadata_conditions_map() {
        let none = BTreeMap::new();
        let mut cases = vec![
            (
                150,
                "chart_difficulty_0".to_owned(),
                "chart.difficulty_valid && chart.difficulty == 0".to_owned(),
            ),
            (
                170,
                "song_no_bga".to_owned(),
                "chart.bga_valid && !chart.bga".to_owned(),
            ),
            (
                171,
                "song_bga".to_owned(),
                "chart.bga_valid && chart.bga".to_owned(),
            ),
            (
                180,
                "chart_judge_veryhard".to_owned(),
                "chart.judge_class_valid && chart.judge_class == 0".to_owned(),
            ),
        ];
        for k in 1..=5 {
            cases.push((
                150 + k,
                format!("chart_difficulty_{k}"),
                format!("chart.difficulty == {k}"),
            ));
        }
        for (k, name) in [(1, "hard"), (2, "normal"), (3, "easy"), (4, "veryeasy")] {
            cases.push((
                180 + k,
                format!("chart_judge_{name}"),
                format!("chart.judge_class == {k}"),
            ));
        }
        for (id, name, src) in cases {
            assert_eq!(numeric(id, &none), expr(&src, false), "{id}");
            assert_eq!(named(&name), Some(expr(&src, false)), "{name}");
            assert_eq!(
                numeric(-id, &none),
                expr(&format!("!({src})"), false),
                "{id}"
            );
            let scope = skin_model::Scope::new(&skin_model::PLAY);
            assert!(skin_model::compile(&src, &scope, skin_model::Ty::Bool).is_ok());
        }
        // The chart's own images (S10-12), 192 and 193 (the banner)
        // still unsupported.
        for (id, name, src) in [
            (190, "no_stagefile", "!chart.stagefile"),
            (191, "stagefile", "chart.stagefile"),
            (194, "no_backbmp", "!chart.backbmp"),
            (195, "backbmp", "chart.backbmp"),
        ] {
            assert_eq!(numeric(id, &none), expr(src, false), "{id}");
            assert_eq!(named(name), Some(expr(src, false)), "{name}");
            assert_eq!(
                numeric(-id, &none),
                expr(&format!("!({src})"), false),
                "{id}"
            );
            let scope = skin_model::Scope::new(&skin_model::PLAY);
            assert!(skin_model::compile(src, &scope, skin_model::Ty::Bool).is_ok());
        }
        assert_eq!(numeric(192, &none), Cond::Unsupported(192));
        assert_eq!(numeric(-193, &none), Cond::Unsupported(-193));
    }

    /// The judgment class options on the result screen are play's
    /// expressions over the result schema's `chart.judge_class`, by id
    /// and by name, a negation wrapping the whole (180's validity
    /// included), and no group guard: the class is the chart's under
    /// every status. The decision screen's stay unsupported.
    #[test]
    fn judge_class_conditions_map_on_the_result_screen() {
        let none = BTreeMap::new();
        let scope = skin_model::Scope::new(&skin_model::RESULT);
        for (id, name, src) in [
            (
                180,
                "chart_judge_veryhard",
                "chart.judge_class_valid && chart.judge_class == 0",
            ),
            (181, "chart_judge_hard", "chart.judge_class == 1"),
            (182, "chart_judge_normal", "chart.judge_class == 2"),
            (183, "chart_judge_easy", "chart.judge_class == 3"),
            (184, "chart_judge_veryeasy", "chart.judge_class == 4"),
        ] {
            assert_eq!(
                numeric_in(ScreenKind::Result, id, &none),
                expr(src, false),
                "{id}"
            );
            assert_eq!(
                named_in(ScreenKind::Result, name),
                Some(expr(src, false)),
                "{name}"
            );
            assert_eq!(
                numeric_in(ScreenKind::Result, -id, &none),
                expr(&format!("!({src})"), false),
                "{id}"
            );
            assert_eq!(numeric(id, &none), expr(src, false), "{id}: play's");
            assert!(skin_model::compile(src, &scope, skin_model::Ty::Bool).is_ok());
            assert_eq!(
                numeric_in(ScreenKind::Decision, id, &none),
                Cond::Unsupported(id),
                "{id}"
            );
        }
    }

    #[test]
    fn cover_bpm_change_and_timing_conditions_map() {
        let none = BTreeMap::new();
        for (id, name, src, d4) in [
            (
                176,
                "chart_no_bpmchange",
                "bpm.change_valid && !bpm.change",
                true,
            ),
            (177, "chart_bpmchange", "bpm.change", true),
            (80, "now_loading", "on(loading)", false),
            (81, "loaded", "!on(loading)", false),
            (270, "lanecover1_changing", "cover.adjusting", false),
            (271, "lanecover1_on", "cover.enabled", false),
            (272, "lift1_on", "lift.enabled", false),
            (273, "hidden1_on", "hidden.enabled", false),
            (
                1_242,
                "judge_1p_early",
                "judge.recent_imperfect && judge.recent_ms > 0",
                false,
            ),
            (
                1_243,
                "judge_1p_late",
                "judge.recent_imperfect && judge.recent_ms < 0",
                false,
            ),
        ] {
            assert_eq!(numeric(id, &none), expr(src, d4));
            assert_eq!(numeric(-id, &none), expr(&format!("!({src})"), d4));
            assert_eq!(named(name), Some(expr(src, d4)));
            assert_eq!(
                named(&format!("!{name}")),
                Some(expr(&format!("!({src})"), d4))
            );
            // The built-ins win over items declared with their numbers.
            let items = BTreeMap::from([(id, false)]);
            assert_eq!(numeric(id, &items), expr(src, d4));
        }
    }

    #[test]
    fn names_negate_and_patterns_parse() {
        assert_eq!(
            named("!!judge_1p_perfect"),
            Some(expr("on(judge.perfect)", false))
        );
        assert_eq!(
            named("!practice_item+2_selected"),
            Some(Cond::Unsupported(-3_021))
        );
        assert_eq!(named("practice_item17"), None);
        assert_eq!(named("myscript"), None);
    }

    #[test]
    fn built_ins_win_over_declared_items() {
        let items = BTreeMap::from([(241, false), (900, true)]);
        assert_eq!(numeric(-241, &items), expr("!(on(judge.perfect))", false));
        assert_eq!(numeric(900, &items), Cond::Fold(true));
        assert_eq!(numeric(-900, &items), Cond::Fold(false));
        assert_eq!(numeric(901, &items), Cond::Undefined(901));
        assert_eq!(numeric(300, &items), Cond::Unsupported(300));
    }

    /// The BGA setting folds options 40 and 41 on every screen but
    /// selection, by number, sign and name, from the setting alone: shown
    /// with `on`, with `autoplay` in an autoplay session; hidden with `off`,
    /// autoplay or not, and with `autoplay` otherwise. It wins over items
    /// declared with its numbers and the opposite values. Selection reads
    /// the setting as the option panels leave it, each frame
    /// (`settings.bga_shown`), whatever the import's.
    #[test]
    fn the_bga_setting_folds_options_40_and_41() {
        use super::super::BgaMode::{Autoplay, Off, On};
        let items = BTreeMap::from([(40, true), (41, false)]);
        let live = |src: &str| Cond::Expr {
            src: src.to_owned(),
            display_deviation: false,
        };
        for (mode, autoplay, shown) in [
            (On, false, true),
            (Off, true, false),
            (Autoplay, true, true),
            (Autoplay, false, false),
        ] {
            let bga = Bga {
                mode,
                autoplay,
                ..Bga::default()
            };
            let at = format!("{mode:?} {autoplay}");
            for kind in [ScreenKind::Play, ScreenKind::Decision, ScreenKind::Result] {
                for (op, holds) in [(40, !shown), (-40, shown), (41, shown), (-41, !shown)] {
                    assert_eq!(
                        super::numeric_in(kind, op, &items, bga),
                        Cond::Fold(holds),
                        "{at} {kind:?} {op}"
                    );
                }
                for (name, holds) in [
                    ("bgaoff", !shown),
                    ("!bgaoff", shown),
                    ("bgaon", shown),
                    ("!bgaon", !shown),
                    ("!!bgaon", shown),
                ] {
                    assert_eq!(
                        super::named_in(kind, name, bga),
                        Some(Cond::Fold(holds)),
                        "{at} {kind:?} {name}"
                    );
                }
            }
            let sel = ScreenKind::Selection;
            for (op, src) in [
                (40, "!settings.bga_shown"),
                (-40, "!(!settings.bga_shown)"),
                (41, "settings.bga_shown"),
                (-41, "!(settings.bga_shown)"),
            ] {
                assert_eq!(
                    super::numeric_in(sel, op, &items, bga),
                    live(src),
                    "{at} {op}"
                );
            }
            assert_eq!(
                super::named_in(sel, "!bgaon", bga),
                Some(live("!(settings.bga_shown)")),
                "{at}"
            );
        }
    }

    /// `table_song` is a scene constant, false, by number and by name, and
    /// wins over an item declared with its number.
    #[test]
    fn the_table_song_condition_is_a_constant_false() {
        let items = BTreeMap::from([(TABLE_SONG, true)]);
        assert_eq!(numeric(1_008, &items), Cond::Fold(false));
        assert_eq!(numeric(-1_008, &items), Cond::Fold(true));
        assert_eq!(named("table_song"), Some(Cond::Fold(false)));
        assert_eq!(named("!table_song"), Some(Cond::Fold(true)));
    }
}
