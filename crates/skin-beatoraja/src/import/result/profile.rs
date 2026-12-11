use skin_model::{RESULT, ResultFields, Scope, Ty, compile, result_timer};

use super::super::policy::EssentialPart;
use super::super::selection::profile::Class;
use super::super::timer::Timer;

const M: i64 = skin_model::RESULT_VALUE_MAX as i64;
const HIDDEN: i64 = skin_model::HIDDEN as i64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResValue {
    pub(crate) expr: &'static str,
    pub(crate) guard: &'static str,
    pub(crate) range: (i64, i64),
    pub(crate) part: Option<EssentialPart>,
}

const fn v(expr: &'static str, guard: &'static str, range: (i64, i64)) -> ResValue {
    ResValue {
        expr,
        guard,
        range,
        part: None,
    }
}

const fn count(expr: &'static str) -> ResValue {
    v(expr, VALID, (0, M))
}

const VALID: &str = "result.valid";

/// A count's share of the chart's notes in whole percent, as the source's
/// `getJudgeCount(i) * 100 / getNotes()` (`IntegerPropertyFactory.java:
/// 503-509`): hidden with no notes.
/// `expr` bounds the count so the product stays an `i32`.
const fn rate_of(expr: &'static str) -> ResValue {
    v(
        expr,
        "result.valid && chart.notes_valid && chart.notes > 0",
        (0, M),
    )
}
const BEST: &str = "best.known";

/// The mean timing deviation in whole ms and its hundredths, each
/// truncated toward 0 with the mean's sign, as the source's are
/// (`skin/property/IntegerPropertyFactory.java:422-433`): the expressions
/// floor, so a negative mean is divided by its magnitude.
const MEAN_WHOLE: &str = "if timing.mean_x100 < 0 then -(abs(timing.mean_x100) / 100) \
     else timing.mean_x100 / 100";
const MEAN_HUNDREDTHS: &str = "if timing.mean_x100 < 0 then -(abs(timing.mean_x100) % 100) \
     else timing.mean_x100 % 100";

pub(crate) const APP: std::ops::RangeInclusive<i32> = 20..=29;

fn player(id: i32) -> Option<ResValue> {
    always(super::super::property::player_field(id)?)
}

fn app(id: i32) -> Option<ResValue> {
    always(super::super::property::app_field(
        u8::try_from(id - 20).ok()?,
    ))
}

fn always(expr: &'static str) -> Option<ResValue> {
    let range = match RESULT.field(expr).map(|(_, f)| f.ty) {
        Some(skin_model::FieldTy::Int { lo, hi }) => (i64::from(lo), i64::from(hi)),
        _ => return None,
    };
    Some(v(expr, "true", range))
}

pub(crate) fn number(id: i32) -> Option<Class<ResValue>> {
    use Class::{Bridge, Omit};
    let early_late = |id: i32| {
        const PAIRS: [&str; 10] = [
            "count.early.perfect",
            "count.late.perfect",
            "count.early.great",
            "count.late.great",
            "count.early.good",
            "count.late.good",
            "count.early.bad",
            "count.late.bad",
            "count.early.poor",
            "count.late.poor",
        ];
        usize::try_from(id - 410)
            .ok()
            .and_then(|i| PAIRS.get(i))
            .map(|e| count(e))
    };
    Some(Bridge(match id {
        // The ids after the first of an arm are the same property, or give
        // the same value on the result (`IntegerPropertyFactory.java` at
        // `0.8.9`: `:136-148`, `:175-189`, `:231-237`, `:499-503`,
        // `:606-656`, `:690-694`).
        71 | 101 | 171 => ResValue {
            part: Some(EssentialPart::ResultScore),
            ..count("ex_score")
        },
        // The EX score less the play's target T, one function in the source
        // (`:186`, `:192`, `:198`, `:707-710`): its target paced over the
        // score's notes, which are all the chart's
        // (`ScoreDataProperty.java:129`, `play/JudgeManager.java:135`), is T
        // itself (`result/MusicResult.java:343`).
        108 | 128 | 153 => v("ex_score - target.ex", VALID, (-M, M)),
        // T, the same in every view, under every status (`:196`).
        151 => v("target.ex", "true", (0, M)),
        // T's rate over the view's judged notes, whole percent and
        // hundredths (`:202-203`), exact as play's 122 and 123.
        157 => v("target.rate_bp / 100", "chart.notes_valid", (0, M / 100)),
        158 => v("target.rate_bp % 100", "chart.notes_valid", (0, 99)),
        // The chart's, shown without a result too
        // (`IntegerPropertyFactory.java:562-576`).
        74 | 106 => v("chart.notes", "chart.notes_valid", (0, M)),
        75 | 105 | 174 => count("max_combo"),
        // Twice the notes, with a score (`:127-129`).
        72 => v(
            "clamp(chart.notes, 0, 1073741823) * 2",
            "result.valid && chart.notes_valid",
            (0, M),
        ),
        // Each grade's share of the notes in whole percent, hidden with no
        // notes (`:503-509`).
        85 => rate_of("clamp(count.perfect, 0, 21474836) * 100 / chart.notes"),
        86 => rate_of("clamp(count.great, 0, 21474836) * 100 / chart.notes"),
        87 => rate_of("clamp(count.good, 0, 21474836) * 100 / chart.notes"),
        88 => rate_of("clamp(count.bad, 0, 21474836) * 100 / chart.notes"),
        89 => rate_of("clamp(count.poor, 0, 21474836) * 100 / chart.notes"),
        76 | 177 => count("result.bp"),
        90 => v("chart.bpm_max_x100 / 100", "chart.bpm_valid", (0, M / 100)),
        91 => v("chart.bpm_min_x100 / 100", "chart.bpm_valid", (0, M / 100)),
        45..=49 | 96 => v("chart.level", "chart.level_valid", (-M, M)),
        102 | 115 | 155 => v("rate.current_bp / 100", "result.rate_valid", (0, M / 100)),
        103 | 116 | 156 => v("rate.current_bp % 100", "result.rate_valid", (0, 99)),
        107 => v("gauge / 10", VALID, (0, 100)),
        407 => v("gauge % 10", VALID, (0, 9)),
        80 | 110 => count("count.perfect"),
        81 | 111 => count("count.great"),
        82 | 112 => count("count.good"),
        83 | 113 => count("count.bad"),
        84 | 114 => count("count.poor"),
        150 | 170 => v("best.ex", BEST, (0, M)),
        154 => count("result.next_rank"),
        // One function in the source (`IntegerPropertyFactory.java:197`,
        // `:232`): the EX score less the best's.
        152 | 172 => v("best.ex_diff", BEST, (-M, M)),
        // Hidden with no previous BP, as the source's `MIN_VALUE`
        // (`IntegerPropertyFactory.java:712-732`).
        176 => v("best.bp", BEST, (HIDDEN, M)),
        173 => v("best.max_combo", BEST, (HIDDEN, M)),
        175 => v("best.max_combo_diff", BEST, (HIDDEN, M)),
        178 => v("best.bp_diff", BEST, (HIDDEN, M)),
        183 => v("best.rate_bp / 100", "best.rate_valid", (0, M / 100)),
        184 => v("best.rate_bp % 100", "best.rate_valid", (0, 99)),
        368 => v("chart.total", "chart.total_valid", (0, M)),
        370 => ResValue {
            part: Some(EssentialPart::ResultStatus),
            ..v("result.clear", VALID, (0, i64::from(skin_model::CLEAR_MAX)))
        },
        371 => v("best.clear", BEST, (0, i64::from(skin_model::CLEAR_MAX))),
        // The mean absolute duration in whole ms and its hundredths
        // (`IntegerPropertyFactory.java:410-420`), shown with no timing
        // sample too.
        372 => v("duration_10us / 100", "duration.valid", (0, M / 100)),
        373 => v("duration_10us % 100", "duration.valid", (0, 99)),
        374 => v(MEAN_WHOLE, "timing.valid", (-M / 100, M / 100)),
        375 => v(MEAN_HUNDREDTHS, "timing.valid", (-99, 99)),
        // The standard deviation in whole ms and its hundredths
        // (`:434-440`); it is never negative.
        376 => v("timing.sd_x100 / 100", "timing.valid", (0, M / 100)),
        377 => v("timing.sd_x100 % 100", "timing.valid", (0, 99)),
        410..=419 => early_late(id)?,
        420 => count("count.empty_poor"),
        421 => count("count.early.empty_poor"),
        422 => count("count.late.empty_poor"),
        423 => count("count.fast"),
        424 => count("count.slow"),
        // Each count bounded to half the range so the sum stays an `i32`:
        // exact for any chart, whose objects the parser caps far below.
        425 => v(
            "clamp(count.bad, 0, 1073741823) + clamp(count.poor, 0, 1073741823)",
            VALID,
            (0, M),
        ),
        // POOR and MISS, and BAD, POOR and MISS (`:463-467`), each count
        // bounded as 425's.
        426 => v(
            "clamp(count.poor, 0, 1073741823) + clamp(count.empty_poor, 0, 1073741823)",
            VALID,
            (0, M),
        ),
        427 => v(
            "clamp(count.bad, 0, 715827882) + clamp(count.poor, 0, 715827882)              + clamp(count.empty_poor, 0, 715827882)",
            VALID,
            (0, M),
        ),
        1163 => v("chart.length_ms / 60000", "chart.length_valid", (0, 35_791)),
        1164 => v("chart.length_ms / 1000 % 60", "chart.length_valid", (0, 59)),
        20..=29 => app(id)?,
        17..=19 | 30..=37 | 333 => player(id)?,
        179 | 180 | 182 | 380..=399 => {
            return Some(Omit);
        }
        _ => return None,
    }))
}

pub(crate) fn text(id: i32) -> Option<Class<()>> {
    use Class::{Bridge, Omit};
    Some(match id {
        3 | 10 | 12 | 14 | 16 => Bridge(()),
        120..=129 | 1003 | 1020 => Omit,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResOption {
    Expr(&'static str),
    Constant(bool),
    JudgeClass,
}

const GRADES: [&str; 8] = [
    "result.grade == 7",
    "result.grade == 6",
    "result.grade == 5",
    "result.grade == 4",
    "result.grade == 3",
    "result.grade == 2",
    "result.grade == 1",
    "result.grade == 0",
];
const BEST_GRADES: [&str; 8] = [
    "best.grade == 7",
    "best.grade == 6",
    "best.grade == 5",
    "best.grade == 4",
    "best.grade == 3",
    "best.grade == 2",
    "best.grade == 1",
    "best.grade == 0",
];
const DIFFICULTIES: [&str; 6] = [
    "chart.difficulty == 0",
    "chart.difficulty == 1",
    "chart.difficulty == 2",
    "chart.difficulty == 3",
    "chart.difficulty == 4",
    "chart.difficulty == 5",
];

pub(crate) const REPLAY_SLOTS: [i32; 12] = [
    196, 197, 198, 1196, 1197, 1198, 1199, 1200, 1201, 1202, 1203, 1204,
];
const REPLAY_SLOT_STATES: [&str; 12] = [
    "replay.slot.1 == 0",
    "replay.slot.1 == 1",
    "replay.slot.1 == 2",
    "replay.slot.2 == 0",
    "replay.slot.2 == 1",
    "replay.slot.2 == 2",
    "replay.slot.3 == 0",
    "replay.slot.3 == 1",
    "replay.slot.3 == 2",
    "replay.slot.4 == 0",
    "replay.slot.4 == 1",
    "replay.slot.4 == 2",
];

fn replay_slot(id: i32) -> Option<ResOption> {
    let k = REPLAY_SLOTS.iter().position(|&s| s == id)?;
    Some(ResOption::Expr(REPLAY_SLOT_STATES.get(k)?))
}

fn from(table: &'static [&'static str], k: i32) -> ResOption {
    let k = usize::try_from(k).unwrap_or(usize::MAX);
    ResOption::Expr(table.get(k).copied().unwrap_or("false"))
}

pub(crate) fn option(id: i32) -> Option<Class<ResOption>> {
    use ResOption::{Constant, Expr};
    Some(Class::Bridge(match id {
        // The emphasized gauge cleared, or not (`BooleanPropertyFactory.java:
        // 648-657`); neither while the view has no result.
        90 => Expr("result.cleared"),
        91 => Expr("!result.cleared"),
        150..=155 => from(&DIFFICULTIES, id - 150),
        160 => Constant(true),
        161..=164 => Constant(false),
        177 => Expr("chart.bpm_changes"),
        // The attempt's chart's class, as play's (`BooleanPropertyFactory.
        // java:448-452`, static on this screen, `:219`, `:256`).
        180..=184 => from(&crate::import::ops::JUDGE_CLASSES, id - 180),
        300..=307 => from(&GRADES, id - 300),
        320..=327 => from(&BEST_GRADES, id - 320),
        330 => Expr("best.ex_updated"),
        332 => Expr("best.bp_updated"),
        335 => Expr("best.rate_updated"),
        352 => Expr("ex_score > target.ex"),
        353 => Expr("ex_score < target.ex"),
        354 => Expr("ex_score == target.ex"),
        1100 => Expr("result.clear == 2"),
        1101 => Expr("result.clear == 3"),
        2244 => Expr("count.bad > 0"),
        2245 => Expr("count.poor > 0"),
        50 => Constant(true),
        51 => Constant(false),
        196..=198 | 1196..=1204 => replay_slot(id)?,
        // The chart's stage file and back image, as the attempt resolved
        // them before any result import (`BooleanPropertyFactory.java:
        // 529-540`, static on this screen, `:219`).
        190 => Expr("!chart.stagefile"),
        191 => Expr("chart.stagefile"),
        194 => Expr("!chart.backbmp"),
        195 => Expr("chart.backbmp"),
        280..=283 | 289 | 290 | 1008 => Constant(false),
        _ => return None,
    }))
}

pub(crate) fn timer(id: i32) -> Timer {
    match id {
        2 => Timer::Builtin(result_timer::FADEOUT),
        0 | 173 | 174 => Timer::Unset,
        _ => Timer::Unsupported,
    }
}

pub(crate) const CLEAR_TYPE: &str = "if result.valid then result.clear else -1";

pub(crate) fn image_index(id: i32) -> Option<Class<&'static str>> {
    use Class::Bridge;
    Some(match id {
        370 => Bridge(CLEAR_TYPE),
        371 => Bridge("if best.known then best.clear else -1"),
        42 => Bridge("lane_option"),
        450 => Bridge("lane_source.1"),
        451 => Bridge("lane_source.2"),
        452 => Bridge("lane_source.3"),
        453 => Bridge("lane_source.4"),
        454 => Bridge("lane_source.5"),
        455 => Bridge("lane_source.6"),
        456 => Bridge("lane_source.7"),
        457 => Bridge("0"),
        _ => return None,
    })
}

pub(crate) fn status_index(id: i32) -> bool {
    id == 370
}

#[cfg(test)]
pub(crate) fn event(id: i32) -> Option<Class<()>> {
    // The lane option's cycle is the select screen's
    // (`EventFactory.java:280-286`): a no-op here.
    (id == 42).then_some(Class::Omit)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Read {
    Value(i32),
    Unavailable,
}

pub(crate) fn read_number(value: &ResValue, fields: &ResultFields) -> Read {
    read(value.guard, value.expr, Ty::Int, fields)
}

pub(crate) fn option_guard(id: i32) -> &'static str {
    match id {
        90 | 91 | 352..=354 | 1100 | 1101 | 2244 | 2245 => VALID,
        300..=307 => "result.rate_valid",
        320..=327 | 335 => "best.rate_valid",
        330 | 332 => BEST,
        177 => "chart.bpm_valid",
        _ => "true",
    }
}

pub(crate) fn read_option(id: i32, fields: &ResultFields) -> Read {
    match option(id) {
        Some(Class::Bridge(ResOption::Expr(src))) => read(option_guard(id), src, Ty::Bool, fields),
        _ => Read::Unavailable,
    }
}

fn read(guard: &str, src: &str, ty: Ty, fields: &ResultFields) -> Read {
    let scope = Scope::new(&RESULT);
    let state = fields.state();
    let Ok(g) = compile(guard, &scope, Ty::Bool) else {
        return Read::Unavailable;
    };
    if !g.eval_bool(&state) {
        return Read::Unavailable;
    }
    let Ok(p) = compile(src, &scope, ty) else {
        return Read::Unavailable;
    };
    match ty {
        Ty::Bool => Read::Value(i32::from(p.eval_bool(&state))),
        _ => Read::Value(p.eval(&state)),
    }
}

#[cfg(test)]
mod tests;
