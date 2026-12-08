use bms_model::JudgmentHeader;
use rules::{HeaderPolicy, JudgeRank};
use skin_model::{ResultFields, ScreenKind};

use crate::import::result::profile::{self, Read, ResOption};
use crate::import::selection::profile::Class;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fact<T> {
    Known(T),
    Pending,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgeClass {
    VeryHard,
    Hard,
    Normal,
    Easy,
    VeryEasy,
}

const RANK_RATES: [i64; 5] = [25, 50, 75, 100, 125];
const RANK_2_RATE: i64 = 75;

const JUDGE_CLASS_FIRST: i32 = 180;
const AUTOPLAY_OFF: i32 = 32;
const AUTOPLAY_ON: i32 = 33;
const COURSE_MODE: i32 = 290;

impl JudgeClass {
    const ALL: [Self; 5] = [
        Self::VeryHard,
        Self::Hard,
        Self::Normal,
        Self::Easy,
        Self::VeryEasy,
    ];

    #[must_use]
    pub fn of_headers(headers: &[JudgmentHeader]) -> Option<Self> {
        Self::of_rank(HeaderPolicy::DefExRankFirst.read(headers).rank)
    }

    #[must_use]
    pub fn of_rank(rank: Option<JudgeRank>) -> Option<Self> {
        Self::band(Self::percent(rank))
    }

    fn percent(rank: Option<JudgeRank>) -> i64 {
        match rank {
            None => RANK_2_RATE,
            Some(JudgeRank::Rank(r)) => usize::try_from(r)
                .ok()
                .and_then(|i| RANK_RATES.get(i))
                .map_or(RANK_2_RATE, |&rate| rate),
            Some(JudgeRank::DefExRankMilli(m)) => {
                m.div_euclid(1_000).saturating_mul(RANK_2_RATE) / 100
            }
        }
    }

    const fn band(j: i64) -> Option<Self> {
        Some(match j {
            0 | 10..35 => Self::VeryHard,
            1 | 35..60 => Self::Hard,
            2 | 60..85 => Self::Normal,
            3 | 85..110 => Self::Easy,
            4 | 110.. => Self::VeryEasy,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn index(self) -> u8 {
        match self {
            Self::VeryHard => 0,
            Self::Hard => 1,
            Self::Normal => 2,
            Self::Easy => 3,
            Self::VeryEasy => 4,
        }
    }

    fn of_option(id: i32) -> Option<Self> {
        let i = usize::try_from(id.checked_sub(JUDGE_CLASS_FIRST)?).ok()?;
        Self::ALL.get(i).copied()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImportFacts {
    pub scene: ScreenKind,
    pub autoplay: Fact<bool>,
    pub judge_class: Fact<Option<JudgeClass>>,
    pub play_level: Fact<i32>,
    pub result: Fact<ResultFields>,
    pub result_inputs: Fact<()>,
    pub total: Fact<i32>,
    pub chart_notes: Fact<i32>,
}

impl ImportFacts {
    #[must_use]
    pub fn unavailable(scene: ScreenKind) -> Self {
        Self {
            scene,
            autoplay: Fact::Unavailable,
            judge_class: Fact::Unavailable,
            play_level: Fact::Unavailable,
            result: Fact::Unavailable,
            result_inputs: Fact::Unavailable,
            total: Fact::Unavailable,
            chart_notes: Fact::Unavailable,
        }
    }

    #[must_use]
    pub fn base(scene: ScreenKind, autoplay: Fact<bool>) -> Self {
        let (judge_class, play_level, chart) = if scene == ScreenKind::Selection {
            (Fact::Unavailable, Fact::Unavailable, Fact::Unavailable)
        } else {
            (Fact::Pending, Fact::Pending, Fact::Pending)
        };
        let (result, result_inputs) = if scene == ScreenKind::Result {
            (Fact::Pending, Fact::Pending)
        } else {
            (Fact::Unavailable, Fact::Unavailable)
        };
        Self {
            scene,
            autoplay,
            judge_class,
            play_level,
            result,
            result_inputs,
            total: chart,
            chart_notes: chart,
        }
    }

    #[must_use]
    pub fn result_probe(fields: ResultFields) -> Self {
        Self {
            result: Fact::Known(fields),
            result_inputs: Fact::Pending,
            ..Self::base(ScreenKind::Result, Fact::Unavailable)
        }
    }

    fn value(&self, fact: FactId) -> Fact<FactValue> {
        match fact {
            FactId::Autoplay => match self.autoplay {
                Fact::Known(b) => Fact::Known(FactValue::Bool(b)),
                Fact::Pending => Fact::Pending,
                Fact::Unavailable => Fact::Unavailable,
            },
            FactId::JudgeClass => match self.judge_class {
                Fact::Known(c) => Fact::Known(FactValue::Class(c)),
                Fact::Pending => Fact::Pending,
                Fact::Unavailable => Fact::Unavailable,
            },
            FactId::PlayLevel => match self.play_level {
                Fact::Known(l) => Fact::Known(FactValue::Level(l)),
                Fact::Pending => Fact::Pending,
                Fact::Unavailable => Fact::Unavailable,
            },
            FactId::ChartTotal => Self::int(self.total),
            FactId::ChartNotes => Self::int(self.chart_notes),
            FactId::ResultNumber(n) => {
                let bridged = profile::number(n);
                if let Some(Class::Bridge(v)) = bridged
                    && self.inputs_pending(&[v.expr, v.guard])
                {
                    return Fact::Pending;
                }
                self.read_result(|fields| {
                    let Some(Class::Bridge(v)) = bridged else {
                        return Read::Unavailable;
                    };
                    profile::read_number(&v, fields)
                })
            }
            FactId::ResultOption(n) => {
                if let Some(Class::Bridge(ResOption::Expr(src))) = profile::option(n)
                    && self.inputs_pending(&[src, profile::option_guard(n)])
                {
                    return Fact::Pending;
                }
                self.read_result(|fields| profile::read_option(n, fields))
            }
        }
    }

    fn inputs_pending(&self, srcs: &[&str]) -> bool {
        self.result_inputs == Fact::Pending && srcs.iter().any(|s| names_attempt_input(s))
    }

    fn int(fact: Fact<i32>) -> Fact<FactValue> {
        match fact {
            Fact::Known(v) => Fact::Known(FactValue::Int(v)),
            Fact::Pending => Fact::Pending,
            Fact::Unavailable => Fact::Unavailable,
        }
    }

    pub(crate) fn chart(&self, fact: FactId) -> Fact<i32> {
        match fact {
            FactId::ChartTotal => self.total,
            FactId::ChartNotes => self.chart_notes,
            _ => Fact::Unavailable,
        }
    }

    fn read_result(&self, read: impl FnOnce(&ResultFields) -> Read) -> Fact<FactValue> {
        match self.result {
            Fact::Known(fields) => match read(&fields) {
                Read::Value(v) => Fact::Known(FactValue::Int(v)),
                Read::Unavailable => Fact::Unavailable,
            },
            Fact::Pending => Fact::Pending,
            Fact::Unavailable => Fact::Unavailable,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactId {
    Autoplay,
    JudgeClass,
    PlayLevel,
    ChartTotal,
    ChartNotes,
    ResultNumber(i32),
    ResultOption(i32),
}

impl FactId {
    #[must_use]
    pub fn reads_view(self) -> bool {
        match self {
            Self::Autoplay
            | Self::JudgeClass
            | Self::PlayLevel
            | Self::ChartTotal
            | Self::ChartNotes => false,
            Self::ResultNumber(n) => match profile::number(n) {
                Some(Class::Bridge(v)) => !(chart_only(v.expr) && chart_only(v.guard)),
                _ => true,
            },
            Self::ResultOption(n) => match profile::option(n) {
                Some(Class::Bridge(ResOption::Expr(src))) => {
                    !(chart_only(src) && chart_only(profile::option_guard(n)))
                }
                Some(Class::Bridge(ResOption::Constant(_))) => false,
                _ => true,
            },
        }
    }
}

fn chart_only(src: &str) -> bool {
    names(src).all(|t| {
        matches!(
            t,
            "if" | "then" | "else" | "true" | "false" | "abs" | "clamp"
        ) || (t.starts_with("chart.") && !t.starts_with("chart.notes"))
            || t == "target.ex"
    })
}

fn names_attempt_input(src: &str) -> bool {
    names(src).any(|t| t.starts_with("chart.") || t.starts_with("target."))
}

fn names(src: &str) -> impl Iterator<Item = &str> {
    src.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
        .filter(|t| !t.is_empty() && !t.starts_with(|c: char| c.is_ascii_digit()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactValue {
    Bool(bool),
    Class(Option<JudgeClass>),
    Level(i32),
    Int(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FactRead {
    pub fact: FactId,
    pub value: FactValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactDeps {
    pub scene: ScreenKind,
    pub reads: Vec<FactRead>,
}

impl FactDeps {
    #[must_use]
    pub fn holds(&self, now: &ImportFacts) -> bool {
        now.scene == self.scene
            && self
                .reads
                .iter()
                .all(|r| now.value(r.fact) == Fact::Known(r.value))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OptionRead {
    Constant { value: bool, known: bool },
    Fact { value: bool, read: FactRead },
    Pending(FactId),
    Unavailable,
    LiveState,
}

pub(crate) fn option(facts: &ImportFacts, n: i32, bga: crate::import::Bga) -> OptionRead {
    let Some(id) = n
        .checked_abs()
        .filter(|&id| crate::import::ops::is_builtin(id))
    else {
        return OptionRead::Constant {
            value: false,
            known: false,
        };
    };
    let negate = |b: bool| b != (n < 0);
    let constant = |b: bool| OptionRead::Constant {
        value: negate(b),
        known: true,
    };
    let fact = match id {
        AUTOPLAY_OFF | AUTOPLAY_ON if facts.scene != ScreenKind::Play => return constant(false),
        COURSE_MODE | crate::import::ops::TABLE_SONG => return constant(false),
        _ if facts.scene == ScreenKind::Play && crate::import::ops::play_constant_false(id) => {
            return constant(false);
        }
        _ if let Some(on) = crate::import::ops::bga_setting(id, bga) => return constant(on),
        AUTOPLAY_OFF | AUTOPLAY_ON => FactId::Autoplay,
        _ if JudgeClass::of_option(id).is_some() => FactId::JudgeClass,
        _ if facts.scene == ScreenKind::Result && profile::REPLAY_SLOTS.contains(&id) => {
            return OptionRead::LiveState;
        }
        _ if facts.scene == ScreenKind::Result => match profile::option(id) {
            Some(Class::Bridge(ResOption::Constant(b))) => return constant(b),
            Some(Class::Bridge(ResOption::Expr(_))) => FactId::ResultOption(id),
            _ => return OptionRead::LiveState,
        },
        _ if facts.scene == ScreenKind::Decision => {
            match crate::import::decision::profile::option(id) {
                Some(Class::Bridge(ResOption::Constant(b))) => return constant(b),
                _ => return OptionRead::LiveState,
            }
        }
        _ => return OptionRead::LiveState,
    };
    match facts.value(fact) {
        Fact::Known(value) => {
            let on = match value {
                FactValue::Bool(on) => on == (id == AUTOPLAY_ON),
                FactValue::Class(c) => c.is_some() && c == JudgeClass::of_option(id),
                FactValue::Level(_) => false,
                FactValue::Int(v) => v != 0,
            };
            OptionRead::Fact {
                value: negate(on),
                read: FactRead { fact, value },
            }
        }
        Fact::Pending => OptionRead::Pending(fact),
        Fact::Unavailable => OptionRead::Unavailable,
    }
}

const PLAY_LEVEL: i32 = 96;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NumberRead {
    Fact { value: i32, read: FactRead },
    Pending(FactId),
    Unavailable,
    LiveState,
}

pub(crate) fn number(facts: &ImportFacts, n: i32) -> NumberRead {
    let fact = if facts.scene == ScreenKind::Result
        && !profile::APP.contains(&n)
        && matches!(profile::number(n), Some(Class::Bridge(_)))
    {
        FactId::ResultNumber(n)
    } else if n == PLAY_LEVEL {
        FactId::PlayLevel
    } else {
        return NumberRead::LiveState;
    };
    match facts.value(fact) {
        Fact::Known(value @ (FactValue::Level(v) | FactValue::Int(v))) => NumberRead::Fact {
            value: v,
            read: FactRead { fact, value },
        },
        Fact::Known(_) | Fact::Unavailable => NumberRead::Unavailable,
        Fact::Pending => NumberRead::Pending(fact),
    }
}

const TABLE_TEXTS: std::ops::RangeInclusive<i32> = 1001..=1003;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextRead {
    Constant(&'static str),
    LiveState,
}

pub(crate) fn scene_option(n: i32) -> Option<bool> {
    matches!(
        n.checked_abs()?,
        COURSE_MODE | crate::import::ops::TABLE_SONG
    )
    .then_some(n < 0)
}

const CHART_TOTAL: i32 = 368;
const CHART_NOTES: [i32; 2] = [74, 106];

pub(crate) fn chart_fact(n: i32) -> Option<FactId> {
    if n == CHART_TOTAL {
        Some(FactId::ChartTotal)
    } else if CHART_NOTES.contains(&n) {
        Some(FactId::ChartNotes)
    } else {
        None
    }
}

pub(crate) fn scene_text(n: i32) -> bool {
    TABLE_TEXTS.contains(&n)
}

pub(crate) fn text(_facts: &ImportFacts, n: i32) -> TextRead {
    if scene_text(n) {
        TextRead::Constant("")
    } else {
        TextRead::LiveState
    }
}

#[cfg(test)]
mod tests {
    use skin_model::ScreenKind;

    use super::{
        Fact, FactDeps, FactId, FactRead, FactValue, ImportFacts, OptionRead, chart_fact, option,
    };

    #[test]
    fn the_scene_s_constants_hold_off_play() {
        for scene in [
            ScreenKind::Selection,
            ScreenKind::Decision,
            ScreenKind::Result,
        ] {
            let mut f = ImportFacts::unavailable(scene);
            f.autoplay = Fact::Known(true);
            for (n, value) in [
                (32, false),
                (-32, true),
                (33, false),
                (-33, true),
                (290, false),
                (-290, true),
                (1_008, false),
                (-1_008, true),
            ] {
                assert_eq!(
                    option(&f, n, crate::import::Bga::default()),
                    OptionRead::Constant { value, known: true },
                    "{scene:?} {n}"
                );
            }
        }
    }

    #[test]
    fn the_chart_facts_are_pending_only_in_a_charted_base() {
        for scene in [ScreenKind::Play, ScreenKind::Decision, ScreenKind::Result] {
            let base = ImportFacts::base(scene, Fact::Known(false));
            assert_eq!(
                (base.total, base.chart_notes),
                (Fact::Pending, Fact::Pending)
            );
        }
        let base = ImportFacts::base(ScreenKind::Selection, Fact::Known(false));
        assert_eq!(
            (base.total, base.chart_notes),
            (Fact::Unavailable, Fact::Unavailable)
        );
        for scene in [ScreenKind::Play, ScreenKind::Selection] {
            let f = ImportFacts::unavailable(scene);
            assert_eq!(
                (f.total, f.chart_notes),
                (Fact::Unavailable, Fact::Unavailable)
            );
        }
        assert_eq!(chart_fact(368), Some(FactId::ChartTotal));
        assert_eq!(chart_fact(74), Some(FactId::ChartNotes));
        assert_eq!(chart_fact(106), Some(FactId::ChartNotes));
        for n in [96, 75, 105, 107, 367, 369, 0, -368, -74] {
            assert_eq!(chart_fact(n), None, "{n}");
        }
    }

    #[test]
    fn a_specialization_over_the_total_holds_only_for_it() {
        let at = |total, notes| ImportFacts {
            total: Fact::Known(total),
            chart_notes: Fact::Known(notes),
            play_level: Fact::Known(12),
            ..ImportFacts::unavailable(ScreenKind::Play)
        };
        let read = |fact, v| FactRead {
            fact,
            value: FactValue::Int(v),
        };
        let deps = |reads: Vec<FactRead>| FactDeps {
            scene: ScreenKind::Play,
            reads,
        };
        let both = deps(vec![
            read(FactId::ChartTotal, 321),
            read(FactId::ChartNotes, 1_234),
        ]);
        assert!(both.holds(&at(321, 1_234)));
        assert!(!both.holds(&at(450, 1_234)));
        assert!(!both.holds(&at(321, 1_233)));
        assert!(!both.holds(&at(i32::MAX, 1_234)));
        let mut pending = at(321, 1_234);
        pending.total = Fact::Pending;
        assert!(!both.holds(&pending));
        let past = deps(vec![read(FactId::ChartTotal, i32::MAX)]);
        assert!(past.holds(&at(i32::MAX, 7)));
        assert!(!past.holds(&at(321, 1_234)));
        let level = deps(vec![FactRead {
            fact: FactId::PlayLevel,
            value: FactValue::Level(12),
        }]);
        for (total, notes) in [(321, 1_234), (450, 1_914), (i32::MAX, 0)] {
            assert!(level.holds(&at(total, notes)), "{total} {notes}");
        }
    }
}

#[cfg(test)]
mod rank_tests {
    use bms_model::{HeaderValue, JudgmentHeader, JudgmentHeaderName};
    use rules::JudgeRank::{self, DefExRankMilli, Rank};

    use super::JudgeClass::{self, Easy, Hard, Normal, VeryEasy, VeryHard};

    #[test]
    fn a_class_takes_one_validation_in_plain_arithmetic() {
        let header = |rank: Option<JudgeRank>| {
            rank.map(|r| match r {
                Rank(r) => JudgmentHeader {
                    name: JudgmentHeaderName::Rank,
                    value: HeaderValue::integer(i64::from(r)),
                },
                DefExRankMilli(m) => JudgmentHeader {
                    name: JudgmentHeaderName::DefExRank,
                    value: HeaderValue::integer(m / 1_000),
                },
            })
        };
        for (rank, class) in [
            (None, Some(Normal)),
            (Some(Rank(0)), Some(VeryHard)),
            (Some(Rank(1)), Some(Hard)),
            (Some(Rank(3)), Some(Easy)),
            (Some(Rank(4)), Some(VeryEasy)),
            (Some(DefExRankMilli(1_000)), Some(VeryHard)),
            (Some(DefExRankMilli(2_000)), Some(Hard)),
            (Some(DefExRankMilli(10_000)), None),
            (Some(DefExRankMilli(120_000)), Some(Easy)),
            (Some(DefExRankMilli(30_000_000_000)), Some(VeryEasy)),
            (Some(DefExRankMilli(57_266_231_000)), Some(VeryEasy)),
            (Some(DefExRankMilli(57_266_232_000)), Some(VeryEasy)),
            (Some(DefExRankMilli(3_000_000_000_000)), Some(VeryEasy)),
        ] {
            assert_eq!(JudgeClass::of_rank(rank), class, "{rank:?}");
            let headers: Vec<JudgmentHeader> = header(rank).into_iter().collect();
            assert_eq!(JudgeClass::of_headers(&headers), class, "{rank:?}");
        }
    }
}
