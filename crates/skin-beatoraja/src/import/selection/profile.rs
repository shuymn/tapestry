use skin_model::{RatioSource, SelectionText, TargetName, TextField, selection_timer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class<T> {
    Bridge(T),
    Unavailable,
    Omit,
}

impl<T> Class<T> {
    pub(crate) fn map<U>(self, f: impl FnOnce(T) -> U) -> Class<U> {
        match self {
            Self::Bridge(t) => Class::Bridge(f(t)),
            Self::Unavailable => Class::Unavailable,
            Self::Omit => Class::Omit,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelValue {
    Ex,
    ExDifference,
    MaxEx,
    Notes,
    Bp,
    Plays,
    BpmMax,
    BpmMin,
    Level,
    RatePercent,
    RateHundredths,
    NextRank,
    Charts,
    LengthMin,
    LengthSec,
    DisplayOffset,
    SystemVolume,
    KeyVolume,
    BackgroundVolume,
    Duration,
    Green,
    App(u8),
    MaxCombo,
    Clears,
    Fails,
    Point,
    Count(u8),
    ScoreCount(u8),
    Rate(u8),
    Player(&'static str),
    Info(u8),
    PeakHundredths,
    MainBpm,
}

const INFO: [&str; 10] = [
    "selected.key_taps",
    "selected.key_longs",
    "selected.scratch_taps",
    "selected.scratch_longs",
    "selected.density_peak",
    "selected.density_end",
    "selected.density_end_hundredths",
    "selected.density_average",
    "selected.density_average_hundredths",
    "selected.total",
];

const COUNTS: [&str; 23] = [
    "selected.count.perfect",
    "selected.count.great",
    "selected.count.good",
    "selected.count.bad",
    "selected.count.poor",
    "selected.count.empty_poor",
    "selected.count.fast",
    "selected.count.slow",
    "selected.count.early.perfect",
    "selected.count.late.perfect",
    "selected.count.early.great",
    "selected.count.late.great",
    "selected.count.early.good",
    "selected.count.late.good",
    "selected.count.early.bad",
    "selected.count.late.bad",
    "selected.count.early.poor",
    "selected.count.late.poor",
    "selected.count.early.empty_poor",
    "selected.count.late.empty_poor",
    "selected.count.bad_poor",
    "selected.count.poor_miss",
    "selected.count.bad_poor_miss",
];

const RATES: [&str; 5] = [
    "selected.rate.perfect",
    "selected.rate.great",
    "selected.rate.good",
    "selected.rate.bad",
    "selected.rate.poor",
];

impl SelValue {
    pub(crate) fn expr(self) -> &'static str {
        match self {
            Self::Ex | Self::ExDifference => "selected.ex",
            // Source: SF-020
            Self::MaxEx => "(if (selected.played) then (selected.max_ex) else 0)",
            Self::Notes => "selected.notes",
            Self::Bp => "selected.bp",
            Self::Plays => "selected.plays",
            Self::BpmMax => "selected.bpm_max",
            Self::BpmMin => "selected.bpm_min",
            Self::Level => "selected.level",
            Self::RatePercent => "selected.rate_percent",
            Self::RateHundredths => "selected.rate_hundredths",
            Self::NextRank => "selected.next_rank",
            Self::Charts => "cursor.charts",
            Self::LengthMin => "selected.length_min",
            Self::LengthSec => "selected.length_sec",
            Self::DisplayOffset => "settings.display_offset",
            Self::SystemVolume => "settings.volume_system",
            Self::KeyVolume => "settings.volume_key",
            Self::BackgroundVolume => "settings.volume_background",
            Self::Duration => "settings.duration",
            Self::Green => "settings.green",
            Self::App(n) => super::super::property::app_field(n),
            Self::MaxCombo => "selected.max_combo",
            Self::Clears => "selected.clears",
            Self::Fails => "selected.fails",
            Self::Point => "selected.point",
            Self::Count(n) | Self::ScoreCount(n) => COUNTS
                .get(usize::from(n))
                .copied()
                .unwrap_or("selected.count.perfect"),
            Self::Rate(n) => RATES
                .get(usize::from(n))
                .copied()
                .unwrap_or("selected.rate.perfect"),
            Self::Player(field) => field,
            Self::Info(n) => INFO
                .get(usize::from(n))
                .copied()
                .unwrap_or("selected.key_taps"),
            Self::PeakHundredths => "0",
            Self::MainBpm => "selected.main_bpm",
        }
    }

    pub(crate) fn availability(self) -> &'static str {
        match self {
            Self::Ex | Self::Bp => "selected.best",
            // Source: SF-020
            Self::MaxEx => "!selected.played || selected.max_ex_valid",
            Self::Plays | Self::MaxCombo | Self::Clears | Self::Fails | Self::ScoreCount(_) => {
                "selected.played"
            }
            Self::Rate(_) => "selected.play_notes_valid",
            Self::Point | Self::Count(_) => "true",
            Self::Notes | Self::BpmMax | Self::BpmMin | Self::LengthMin | Self::LengthSec => {
                "selected.summary"
            }
            Self::Level => "cursor.chart",
            Self::Info(_) | Self::PeakHundredths => "cursor.chart && selected.info_valid",
            Self::MainBpm => "cursor.chart && selected.info_valid && selected.main_bpm_valid",
            Self::RatePercent | Self::RateHundredths | Self::NextRank => "selected.rate_valid",
            Self::Charts => "cursor.folder || cursor.all",
            Self::ExDifference
            | Self::Player(_)
            | Self::DisplayOffset
            | Self::SystemVolume
            | Self::KeyVolume
            | Self::BackgroundVolume
            | Self::App(_) => "true",
            Self::Duration | Self::Green => "settings.floating",
        }
    }
}

pub(crate) fn number(id: i32) -> Option<Class<SelValue>> {
    use Class::{Bridge, Omit};
    Some(match id {
        71 | 101 | 150 | 171 => Bridge(SelValue::Ex),
        108 | 128 | 152 | 153 | 172 => Bridge(SelValue::ExDifference),
        72 => Bridge(SelValue::MaxEx),
        74 | 106 => Bridge(SelValue::Notes),
        76 | 177 => Bridge(SelValue::Bp),
        77 => Bridge(SelValue::Plays),
        90 => Bridge(SelValue::BpmMax),
        91 => Bridge(SelValue::BpmMin),
        45..=49 | 96 => Bridge(SelValue::Level),
        102 | 115 | 155 => Bridge(SelValue::RatePercent),
        103 | 116 | 156 => Bridge(SelValue::RateHundredths),
        154 => Bridge(SelValue::NextRank),
        300 => Bridge(SelValue::Charts),
        1163 => Bridge(SelValue::LengthMin),
        1164 => Bridge(SelValue::LengthSec),
        12 => Bridge(SelValue::DisplayOffset),
        57 => Bridge(SelValue::SystemVolume),
        58 => Bridge(SelValue::KeyVolume),
        59 => Bridge(SelValue::BackgroundVolume),
        312 => Bridge(SelValue::Duration),
        313 => Bridge(SelValue::Green),
        20..=29 => Bridge(SelValue::App(u8::try_from(id - 20).ok()?)),
        75 | 105 | 174 => Bridge(SelValue::MaxCombo),
        78 => Bridge(SelValue::Clears),
        79 => Bridge(SelValue::Fails),
        80..=84 => Bridge(SelValue::ScoreCount(u8::try_from(id - 80).ok()?)),
        85..=89 => Bridge(SelValue::Rate(u8::try_from(id - 85).ok()?)),
        100 => Bridge(SelValue::Point),
        110..=114 => Bridge(SelValue::Count(u8::try_from(id - 110).ok()?)),
        410..=419 => Bridge(SelValue::Count(u8::try_from(id - 410 + 8).ok()?)),
        420 => Bridge(SelValue::Count(5)),
        421 => Bridge(SelValue::Count(18)),
        422 => Bridge(SelValue::Count(19)),
        423 => Bridge(SelValue::Count(6)),
        424 => Bridge(SelValue::Count(7)),
        425..=427 => Bridge(SelValue::Count(u8::try_from(id - 425 + 20).ok()?)),
        17..=19 | 30..=37 | 333 => {
            Bridge(SelValue::Player(super::super::property::player_field(id)?))
        }
        350..=353 => Bridge(SelValue::Info(u8::try_from(id - 350).ok()?)),
        360 => Bridge(SelValue::Info(4)),
        361 => Bridge(SelValue::PeakHundredths),
        362..=365 => Bridge(SelValue::Info(u8::try_from(id - 362 + 5).ok()?)),
        368 => Bridge(SelValue::Info(9)),
        92 => Bridge(SelValue::MainBpm),
        179 | 180 | 227 | 241 | 271 | 283 | 284 | 354 | 380..=384 => Omit,
        _ => return None,
    })
}

// Source: SF-020
pub(crate) fn absent_number(id: i32) -> Option<i32> {
    const MIN: i32 = i32::MIN;
    Some(match id {
        71 | 101 | 171 => MIN,
        150 => 0,
        72 => 0,
        76 | 177 => MIN,
        77..=79 => MIN,
        75 | 105 | 174 => MIN,
        80..=84 => MIN,
        85..=89 => MIN,
        102 | 103 | 115 | 116 | 155 | 156 => MIN,
        154 => 0,
        74 | 106 | 90 | 91 | 45..=49 | 96 | 1163 | 1164 => MIN,
        300 => MIN,
        92 | 350..=353 | 360..=365 | 368 => MIN,
        312 | 313 => MIN,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelText {
    Field(TextField),
    Screen(SelectionText),
    Target(TargetName),
}

pub(crate) fn text(id: i32) -> Option<Class<SelText>> {
    use Class::{Bridge, Omit};
    Some(match id {
        10 => Bridge(SelText::Field(TextField::Title)),
        11 => Bridge(SelText::Field(TextField::Subtitle)),
        12 => Bridge(SelText::Field(TextField::FullTitle)),
        13 => Bridge(SelText::Field(TextField::Genre)),
        16 => Bridge(SelText::Field(TextField::FullArtist)),
        30 => Bridge(SelText::Screen(SelectionText::Query)),
        1000 => Bridge(SelText::Screen(SelectionText::Place)),
        3 => Bridge(SelText::Target(TargetName::Chosen)),
        // Source: SF-023
        200..=209 => Bridge(SelText::Target(TargetName::Before(
            u8::try_from(210 - id).ok()?,
        ))),
        210..=219 => Bridge(SelText::Target(TargetName::After(
            u8::try_from(id - 209).ok()?,
        ))),
        1 | 120..=124 | 150..=154 | 1020 => Omit,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelOption {
    Expr(&'static str),
    Constant(bool),
}

const RANKS: [&str; 8] = [
    "selected.rate_valid && selected.rank == 7",
    "selected.rate_valid && selected.rank == 6",
    "selected.rate_valid && selected.rank == 5",
    "selected.rate_valid && selected.rank == 4",
    "selected.rate_valid && selected.rank == 3",
    "selected.rate_valid && selected.rank == 2",
    "selected.rate_valid && selected.rank == 1",
    "selected.rate_valid && selected.rank == 0",
];

const LAMPS: [&str; 11] = [
    "cursor.chart && selected.lamp == 0",
    "cursor.chart && selected.lamp == 1",
    "cursor.chart && selected.lamp == 2",
    "cursor.chart && selected.lamp == 3",
    "cursor.chart && selected.lamp == 4",
    "cursor.chart && selected.lamp == 5",
    "cursor.chart && selected.lamp == 6",
    "cursor.chart && selected.lamp == 7",
    "cursor.chart && selected.lamp == 8",
    "cursor.chart && selected.lamp == 9",
    "cursor.chart && selected.lamp == 10",
];

fn lamp(k: usize) -> SelOption {
    SelOption::Expr(LAMPS.get(k).copied().unwrap_or("false"))
}

const JUDGE_CLASSES: [&str; 5] = [
    "selected.judge_class_valid && selected.judge_class == 0",
    "selected.judge_class == 1",
    "selected.judge_class == 2",
    "selected.judge_class == 3",
    "selected.judge_class == 4",
];

fn judge_class(k: i32) -> SelOption {
    let k = usize::try_from(k).unwrap_or(usize::MAX);
    SelOption::Expr(JUDGE_CLASSES.get(k).copied().unwrap_or("false"))
}

fn rank(k: i32) -> SelOption {
    let k = usize::try_from(k).unwrap_or(usize::MAX);
    SelOption::Expr(RANKS.get(k).copied().unwrap_or("false"))
}

pub(crate) fn option(id: i32) -> Option<Class<SelOption>> {
    use Class::Bridge;
    use SelOption::{Constant, Expr};
    Some(Bridge(match id {
        1 => Expr("cursor.folder || cursor.all"),
        2 | 5 | 160 => Expr("cursor.chart"),
        21 => Expr("on(panel1)"),
        22 => Expr("on(panel2)"),
        23 => Expr("on(panel3)"),
        40 => Expr("!settings.bga_shown"),
        41 => Expr("settings.bga_shown"),
        100 => lamp(0),
        101 => lamp(1),
        1100 => lamp(2),
        1101 => lamp(3),
        102 => lamp(4),
        103 => lamp(5),
        104 => lamp(6),
        1102 => lamp(7),
        105 => lamp(8),
        1103 => lamp(9),
        1104 => lamp(10),
        161..=164 | 1160 | 1161 => Constant(false),
        170 => Expr("cursor.chart && !selected.bga"),
        171 => Expr("selected.bga"),
        176 => Expr("selected.summary && !selected.bpm_change"),
        177 => Expr("selected.bpm_change"),
        174 => Expr("selected.summary && !selected.text"),
        175 => Expr("selected.text"),
        1177 => Expr("selected.stop"),
        180..=184 => judge_class(id - 180),
        190 => Expr("!selected.stagefile"),
        191 => Expr("selected.stagefile"),
        192 => Expr("!selected.banner"),
        193 => Expr("selected.banner"),
        200..=207 => rank(id - 200),
        300..=307 => rank(id - 300),
        50 | 624 => Constant(true),
        197 | 1205 => Expr("selected.replay.1"),
        1197 | 1206 => Expr("selected.replay.2"),
        1200 | 1207 => Expr("selected.replay.3"),
        1203 | 1208 => Expr("selected.replay.4"),
        3
        | 51
        | 60
        | 126..=131
        | 352..=354
        | 606
        | 625
        | 1002..=1007
        | 1010..=1017
        | 1128..=1131 => Constant(false),
        _ => return None,
    }))
}

pub(crate) fn timer(id: i32) -> Option<u16> {
    Some(match id {
        11 => selection_timer::CHANGE,
        21 => selection_timer::PANEL1,
        22 => selection_timer::PANEL2,
        23 => selection_timer::PANEL3,
        _ => return None,
    })
}

pub(crate) const CLEAR_TYPE: &str = "if cursor.chart && selected.played then selected.lamp else -1";

pub(crate) fn image_index(id: i32) -> Option<Class<&'static str>> {
    use Class::{Bridge, Omit};
    Some(match id {
        370 => Bridge(CLEAR_TYPE),
        12 => Bridge("settings.order"),
        40 => Bridge("settings.gauge"),
        42 => Bridge("settings.lane_option"),
        55 => Bridge("settings.fix_hispeed"),
        330 => Bridge("if settings.sudden then 1 else 0"),
        331 => Bridge("if settings.lift then 1 else 0"),
        332 => Bridge("if settings.hidden then 1 else 0"),
        342 => Bridge("if settings.floating then 1 else 0"),
        340 => Bridge("settings.judge_algorithm"),
        78 => Bridge("settings.gauge_shift"),
        341 => Bridge("settings.gauge_shift_floor"),
        308 => Bridge("ln_mode"),
        11 => Bridge("2"),
        301 => Bridge("assist.expand_judge"),
        302 => Bridge("assist.constant"),
        303 => Bridge("assist.judge_area"),
        304 => Bridge("assist.legacy_note"),
        305 => Bridge("assist.mark_note"),
        306 => Bridge("assist.bpm_guide"),
        307 => Bridge("assist.no_mine"),
        43 | 54 | 75 => Bridge("0"),
        15 | 16 | 19 | 77 | 315..=318 => Bridge("0"),
        371 => Omit,
        _ => return None,
    })
}

pub(crate) fn slider(ty: i32) -> Option<Class<RatioSource>> {
    use Class::Bridge;
    Some(match ty {
        1 => Bridge(RatioSource::ListPosition),
        17 => Bridge(RatioSource::SystemVolume),
        18 => Bridge(RatioSource::KeyVolume),
        19 => Bridge(RatioSource::BackgroundVolume),
        _ => return None,
    })
}

pub(crate) fn graph(ty: i32) -> Option<Class<RatioSource>> {
    use Class::{Bridge, Omit};
    Some(match ty {
        147 => Bridge(RatioSource::ExRate),
        140..=144 => Bridge(RatioSource::JudgeRate(u8::try_from(ty - 140).ok()?)),
        145 => Bridge(RatioSource::ComboRate),
        17 => Bridge(RatioSource::SystemVolume),
        18 => Bridge(RatioSource::KeyVolume),
        19 => Bridge(RatioSource::BackgroundVolume),
        -2 | -1 => Omit,
        _ => return None,
    })
}

pub(crate) fn event(id: i32) -> Option<Class<()>> {
    use Class::{Bridge, Omit};
    Some(match id {
        12 | 15 | 19 | 78 | 301..=308 | 315..=318 | 330..=332 | 341 => Bridge(()),
        11 | 13 | 14 | 16 | 17 | 340 | 342 => Omit,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use skin_model::{SELECTION, Scope, Ty, compile};

    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum C {
        N,
        E,
        D,
        K(i32),
    }

    fn of_index(c: Option<Class<&'static str>>) -> Option<C> {
        match c {
            Some(Class::Bridge(e)) => Some(e.parse().map_or(C::N, C::K)),
            c => of(c),
        }
    }

    fn of<T>(c: Option<Class<T>>) -> Option<C> {
        c.map(|c| match c {
            Class::Bridge(_) => C::N,
            Class::Unavailable => C::E,
            Class::Omit => C::D,
        })
    }

    fn rows(spans: &[(i32, i32, C)]) -> Vec<(i32, C)> {
        spans
            .iter()
            .flat_map(|&(a, b, c)| (a..=b).map(move |id| (id, c)))
            .collect()
    }

    const NUMERIC: &[(i32, i32, C)] = &[
        (12, 12, C::N),
        (45, 49, C::N),
        (101, 101, C::N),
        (105, 105, C::N),
        (106, 106, C::N),
        (108, 108, C::N),
        (115, 116, C::N),
        (128, 128, C::N),
        (152, 153, C::N),
        (155, 156, C::N),
        (171, 172, C::N),
        (174, 174, C::N),
        (177, 177, C::N),
        (17, 19, C::N),
        (20, 29, C::N),
        (30, 37, C::N),
        (57, 59, C::N),
        (71, 72, C::N),
        (74, 74, C::N),
        (75, 75, C::N),
        (76, 77, C::N),
        (78, 89, C::N),
        (90, 91, C::N),
        (92, 92, C::N),
        (96, 96, C::N),
        (100, 100, C::N),
        (102, 103, C::N),
        (110, 114, C::N),
        (150, 150, C::N),
        (154, 154, C::N),
        (179, 180, C::D),
        (227, 227, C::D),
        (241, 241, C::D),
        (271, 271, C::D),
        (283, 284, C::D),
        (300, 300, C::N),
        (312, 313, C::N),
        (333, 333, C::N),
        (350, 353, C::N),
        (354, 354, C::D),
        (360, 365, C::N),
        (368, 368, C::N),
        (380, 384, C::D),
        (410, 427, C::N),
        (1163, 1164, C::N),
    ];

    const TEXT: &[(i32, i32, C)] = &[
        (1, 1, C::D),
        (3, 3, C::N),
        (10, 13, C::N),
        (16, 16, C::N),
        (30, 30, C::N),
        (120, 124, C::D),
        (150, 154, C::D),
        (200, 219, C::N),
        (1000, 1000, C::N),
        (1020, 1020, C::D),
    ];

    const IMAGE_INDEX: &[(i32, i32, C)] = &[
        (11, 11, C::K(2)),
        (12, 12, C::N),
        (15, 16, C::K(0)),
        (19, 19, C::K(0)),
        (40, 40, C::N),
        (42, 42, C::N),
        (43, 43, C::K(0)),
        (54, 54, C::K(0)),
        (55, 55, C::N),
        (75, 75, C::K(0)),
        (77, 77, C::K(0)),
        (78, 78, C::N),
        (301, 308, C::N),
        (315, 318, C::K(0)),
        (330, 332, C::N),
        (340, 342, C::N),
        (370, 370, C::N),
        (371, 371, C::D),
    ];

    const EVENT: &[(i32, i32, C)] = &[
        (11, 11, C::D),
        (12, 12, C::N),
        (13, 14, C::D),
        (15, 15, C::N),
        (16, 17, C::D),
        (19, 19, C::N),
        (78, 78, C::N),
        (301, 308, C::N),
        (315, 318, C::N),
        (330, 332, C::N),
        (340, 340, C::D),
        (341, 341, C::N),
        (342, 342, C::D),
    ];

    const OPTION_N: &[(i32, i32)] = &[
        (1, 2),
        (5, 5),
        (21, 23),
        (40, 41),
        (100, 105),
        (160, 164),
        (170, 171),
        (174, 177),
        (180, 184),
        (190, 193),
        (197, 197),
        (200, 207),
        (300, 307),
        (1100, 1104),
        (1160, 1161),
        (1177, 1177),
        (1197, 1197),
        (1200, 1200),
        (1203, 1203),
        (1205, 1208),
    ];
    const OPTION_D: &[(i32, i32, bool)] = &[
        (3, 3, false),
        (50, 50, true),
        (51, 51, false),
        (60, 60, false),
        (126, 131, false),
        (352, 354, false),
        (606, 606, false),
        (624, 624, true),
        (625, 625, false),
        (1002, 1007, false),
        (1010, 1017, false),
        (1128, 1131, false),
    ];

    #[test]
    fn the_judgment_class_options_read_the_selected_chart() {
        for (id, src) in [
            (
                180,
                "selected.judge_class_valid && selected.judge_class == 0",
            ),
            (181, "selected.judge_class == 1"),
            (182, "selected.judge_class == 2"),
            (183, "selected.judge_class == 3"),
            (184, "selected.judge_class == 4"),
        ] {
            assert_eq!(
                option(id),
                Some(Class::Bridge(SelOption::Expr(src))),
                "{id}"
            );
            let scope = skin_model::Scope::new(&skin_model::SELECTION);
            assert!(skin_model::compile(src, &scope, skin_model::Ty::Bool).is_ok());
        }
    }

    #[test]
    fn the_image_options_read_the_selection_table() {
        for (id, src) in [
            (190, "!selected.stagefile"),
            (191, "selected.stagefile"),
            (192, "!selected.banner"),
            (193, "selected.banner"),
        ] {
            assert_eq!(
                option(id),
                Some(Class::Bridge(SelOption::Expr(src))),
                "{id}"
            );
        }
        assert_eq!(option(194), None);
        assert_eq!(option(195), None);
    }

    #[test]
    fn every_profile_id_has_its_class() {
        for (name, table, f) in [
            (
                "numeric",
                NUMERIC,
                (|id| of(number(id))) as fn(i32) -> Option<C>,
            ),
            ("text", TEXT, |id| of(text(id))),
            ("image index", IMAGE_INDEX, |id| of_index(image_index(id))),
            ("event", EVENT, |id| of(event(id))),
        ] {
            let want = rows(table);
            for id in -10..=3_000 {
                let expected = want.iter().find(|&&(i, _)| i == id).map(|&(_, c)| c);
                assert_eq!(f(id), expected, "{name} {id}");
            }
        }
        let n = OPTION_N.iter().flat_map(|&(a, b)| a..=b);
        let d = OPTION_D.iter().flat_map(|&(a, b, _)| a..=b);
        assert_eq!(n.clone().count() + d.clone().count(), 100);
        for id in 0..=3_000 {
            let class = option(id);
            if n.clone().any(|i| i == id) {
                assert!(matches!(class, Some(Class::Bridge(_))), "option {id}");
            } else if let Some(&(.., v)) = OPTION_D.iter().find(|&&(a, b, _)| (a..=b).contains(&id))
            {
                assert_eq!(
                    class,
                    Some(Class::Bridge(SelOption::Constant(v))),
                    "option {id}"
                );
            } else {
                assert_eq!(class, None, "option {id}");
            }
        }
        for (id, slot) in [(11, 1), (21, 2), (22, 3), (23, 4)] {
            assert_eq!(timer(id), Some(slot));
        }
        assert_eq!((0..3_000).filter(|&id| timer(id).is_some()).count(), 4);
        assert_eq!(slider(1), Some(Class::Bridge(RatioSource::ListPosition)));
        assert_eq!(slider(17), Some(Class::Bridge(RatioSource::SystemVolume)));
        assert_eq!(slider(18), Some(Class::Bridge(RatioSource::KeyVolume)));
        assert_eq!(
            slider(19),
            Some(Class::Bridge(RatioSource::BackgroundVolume))
        );
        assert_eq!(graph(147), Some(Class::Bridge(RatioSource::ExRate)));
        assert_eq!(graph(17), Some(Class::Bridge(RatioSource::SystemVolume)));
        assert_eq!(graph(18), Some(Class::Bridge(RatioSource::KeyVolume)));
        assert_eq!(
            graph(19),
            Some(Class::Bridge(RatioSource::BackgroundVolume))
        );
        for ty in [-2, -1] {
            assert_eq!(graph(ty), Some(Class::Omit), "{ty}");
        }
        for (ty, k) in (140..=144).zip(0..) {
            assert_eq!(graph(ty), Some(Class::Bridge(RatioSource::JudgeRate(k))));
        }
        assert_eq!(graph(145), Some(Class::Bridge(RatioSource::ComboRate)));
    }

    // Source: SF-020
    #[test]
    fn every_unavailable_number_has_its_absent_value() {
        let mut guarded = Vec::new();
        for id in 0..=2_000 {
            let unavailable =
                matches!(number(id), Some(Class::Bridge(v)) if v.availability() != "true");
            assert_eq!(absent_number(id).is_some(), unavailable, "{id}");
            if unavailable {
                guarded.push(id);
            }
        }
        assert_eq!(guarded.len(), 57, "{guarded:?}");
        for id in guarded {
            let want = if matches!(id, 72 | 150 | 154) {
                0
            } else {
                i32::MIN
            };
            assert_eq!(absent_number(id), Some(want), "{id}");
        }
    }

    #[test]
    fn every_bridge_compiles_against_the_selection_schema() {
        let scope = Scope::new(&SELECTION);
        for id in 0..=2_000 {
            if let Some(Class::Bridge(v)) = number(id) {
                compile(v.expr(), &scope, Ty::Int).unwrap();
                compile(v.availability(), &scope, Ty::Bool).unwrap();
            }
            if let Some(Class::Bridge(SelOption::Expr(e))) = option(id) {
                compile(e, &scope, Ty::Bool).unwrap();
                compile(&format!("!({e})"), &scope, Ty::Bool).unwrap();
            }
            if let Some(Class::Bridge(e)) = image_index(id) {
                compile(e, &scope, Ty::Int).unwrap();
            }
        }
        compile(CLEAR_TYPE, &scope, Ty::Int).unwrap();
    }

    #[test]
    fn the_assist_lamps_and_options_read_their_own_values() {
        use skin_model::{LampKey, State, selection_field as field};
        let scope = Scope::new(&SELECTION);
        let state = |set: &[(u16, i32)]| {
            let mut fields = vec![0; field::COUNT];
            for &(slot, v) in set {
                fields[usize::from(slot)] = v;
            }
            fields
        };
        let chart = |lamp: LampKey| {
            state(&[
                (field::CURSOR_CHART, 1),
                (field::SELECTED_PLAYED, 1),
                (field::SELECTED_LAMP, i32::try_from(lamp.index()).unwrap()),
            ])
        };
        let clear = compile(CLEAR_TYPE, &scope, Ty::Int).unwrap();
        let bool_of = |id: i32, fields: &[i32]| {
            let Some(Class::Bridge(SelOption::Expr(e))) = option(id) else {
                panic!("{id}");
            };
            let state = State {
                fields,
                timers: &[],
            };
            compile(e, &scope, Ty::Bool).unwrap().eval_bool(&state)
        };
        for key in LampKey::ALL {
            let fields = chart(key);
            let state = State {
                fields: &fields,
                timers: &[],
            };
            assert_eq!(clear.eval(&state), key.clear_type(), "{key:?}");
            assert_eq!(bool_of(1100, &fields), key == LampKey::Assist, "{key:?}");
            assert_eq!(
                bool_of(1101, &fields),
                key == LampKey::AssistEasy,
                "{key:?}"
            );
        }
        assert_eq!(LampKey::Assist.clear_type(), 2);
        assert_eq!(LampKey::AssistEasy.clear_type(), 3);
        for (k, id) in (301..=307).enumerate() {
            let Some(Class::Bridge(e)) = image_index(id) else {
                panic!("{id}");
            };
            let index = compile(e, &scope, Ty::Int).unwrap();
            let slot = field::ASSIST_EXPAND_JUDGE + u16::try_from(k).unwrap();
            for v in [0, 1] {
                let fields = state(&[(slot, v)]);
                let state = State {
                    fields: &fields,
                    timers: &[],
                };
                assert_eq!(index.eval(&state), v, "{id}");
            }
            assert_eq!(event(id), Some(Class::Bridge(())), "{id}");
        }
    }

    #[test]
    fn the_failure_handling_and_its_floor_read_their_fields() {
        use skin_model::{State, selection_field as field};
        let scope = Scope::new(&SELECTION);
        for (id, slot, values) in [
            (78, field::SETTINGS_GAUGE_SHIFT, &[0, 1, 4][..]),
            (341, field::SETTINGS_GAUGE_SHIFT_FLOOR, &[0, 1, 2][..]),
        ] {
            let Some(Class::Bridge(e)) = image_index(id) else {
                panic!("{id}");
            };
            let index = compile(e, &scope, Ty::Int).unwrap();
            for &v in values {
                let mut fields = vec![0; field::COUNT];
                fields[usize::from(slot)] = v;
                let state = State {
                    fields: &fields,
                    timers: &[],
                };
                assert_eq!(index.eval(&state), v, "{id}");
            }
            assert_eq!(event(id), Some(Class::Bridge(())), "{id}");
        }
    }

    #[test]
    fn the_player_totals_read_as_the_fields() {
        use skin_model::{State, selection_field as field};
        let scope = Scope::new(&SELECTION);
        let read = |time: [i32; 3], id: i32| {
            let mut fields = [0; field::COUNT];
            let values = [
                time[0], time[1], time[2], 7, 3, 4, 101, 202, 303, 404, 505, 1_010,
            ];
            for (slot, v) in (field::PLAYER_TIME_H..).zip(values) {
                fields[usize::from(slot)] = v;
            }
            let state = State {
                fields: &fields,
                timers: &[],
            };
            let Some(Class::Bridge(v)) = number(id) else {
                panic!("{id}");
            };
            assert!(
                compile(v.availability(), &scope, Ty::Bool)
                    .unwrap()
                    .eval_bool(&state),
                "{id}"
            );
            compile(v.expr(), &scope, Ty::Int).unwrap().eval(&state)
        };
        for (id, want) in [
            (17, 3),
            (18, 25),
            (19, 45),
            (30, 7),
            (31, 3),
            (32, 4),
            (33, 101),
            (34, 202),
            (35, 303),
            (36, 404),
            (37, 505),
            (333, 1_010),
        ] {
            assert_eq!(read([3, 25, 45], id), want, "{id}");
        }
        let boundary = [596_523, 14, 7];
        assert_eq!([17, 18, 19].map(|id| read(boundary, id)), [596_523, 14, 7]);
    }
}
