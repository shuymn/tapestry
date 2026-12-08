//! The selection profile (docs/stage3.md §3, Selection): one explicit
//! `match` per id space over every id the surveyed selection skins read,
//! each classified. **N** ids are bridged from the selection schema, the
//! player's settings among them (read-only), and the native actions;
//! **E** ids (actions and settings with no native equivalent yet) are
//! unavailable, drawing nothing with a note; **D** ids are a truthful
//! constant or an omission with a note. An action of any class is a
//! pointer target that takes the press: an N action runs, an E or D one
//! does nothing, noted as unavailable or as ignored. An id outside the
//! survey follows the existing rules of its space: an option the source's
//! factory knows is unsupported, one neither built in nor declared never
//! draws, and an unknown number, text or image index is unsupported by
//! its role or resolves to nothing as the factory's does.
//!
//! Every reader of an id, a JSON field's `ref` or `op` and a Lua host
//! read alike, goes through these functions, so the two cannot differ.

use skin_model::{RatioSource, SelectionText, TargetName, TextField, selection_timer};

/// What the profile does with an id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class<T> {
    /// Needed: bridged from the selection schema.
    Bridge(T),
    /// Needed, but with no native equivalent or action yet: it draws
    /// nothing, with a note.
    Unavailable,
    /// Decorative: omitted with a note.
    Omit,
}

impl<T> Class<T> {
    /// The class with its bridge mapped by `f`.
    pub(crate) fn map<U>(self, f: impl FnOnce(T) -> U) -> Class<U> {
        match self {
            Self::Bridge(t) => Class::Bridge(f(t)),
            Self::Unavailable => Class::Unavailable,
            Self::Omit => Class::Omit,
        }
    }
}

/// A selection number as the schema gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelValue {
    Ex,
    /// The EX score less a rival's, a target's or the best's, none of
    /// which selection has: the selected EX, 0 with no score.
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
    /// The settings' display offset, whole ms.
    DisplayOffset,
    /// The system volume's number.
    SystemVolume,
    /// The key and background volumes' numbers.
    KeyVolume,
    BackgroundVolume,
    /// Floating's travel duration and its green number.
    Duration,
    Green,
    /// The application's readouts, 20 to 29 as `id − 20`, play's fields
    /// of the same names.
    App(u8),
    /// The best max combo, of any counted play.
    MaxCombo,
    /// The counted plays that were clears, and the plays less them.
    Clears,
    Fails,
    /// The best EX play's point score.
    Point,
    /// The best EX play's counts, [`COUNTS`]'s entry `n`: 0 without a
    /// score, as the source's judge counts on selection.
    Count(u8),
    /// The best EX play's PERFECT to POOR, drawn only with a score row,
    /// as the source's score-data counts.
    ScoreCount(u8),
    /// The best EX play's PERFECT to POOR in whole percent of its notes.
    Rate(u8),
    /// The player's totals over every counted play: the field of
    /// [`player_field`](super::super::property::player_field), on every
    /// row kind.
    Player(&'static str),
    /// The scan's preview numbers, [`INFO`]'s entry `n`.
    Info(u8),
    /// The peak density's hundredths: 0, as the peak is a whole count of
    /// notes (`song/SongInformation.java:152-156` at `0.8.9`).
    PeakHundredths,
    /// The MAIN tempo in whole BPM.
    MainBpm,
}

/// The scan's preview numbers as the selection schema gives them: the
/// key taps, key long notes, scratch taps and scratch long notes, the peak,
/// end and average densities with their hundredths, and the TOTAL.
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

/// The best EX play's counts as the selection schema gives them: PERFECT
/// to POOR, the empty POORs, FAST, SLOW, the early and late pairs, then
/// BAD and POOR, POOR and the empty POORs, and all three.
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

/// The best EX play's judgment rates, PERFECT to POOR.
const RATES: [&str; 5] = [
    "selected.rate.perfect",
    "selected.rate.great",
    "selected.rate.good",
    "selected.rate.bad",
    "selected.rate.poor",
];

impl SelValue {
    /// Its expression over the selection schema.
    pub(crate) fn expr(self) -> &'static str {
        match self {
            Self::Ex | Self::ExDifference => "selected.ex",
            // The largest EX score reads its absent value, 0, while the
            // chart has no record, its chart maximum known or not: the
            // source reads it from the score data
            // (`skin/property/IntegerPropertyFactory.java:126-128` at
            // `0.8.9`), a direct number included.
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

    /// The condition it is drawn under: absent, it draws nothing, as the
    /// source's `Integer.MIN_VALUE` (`skin/property/IntegerPropertyFactory.java:133-198`).
    pub(crate) fn availability(self) -> &'static str {
        match self {
            Self::Ex | Self::Bp => "selected.best",
            // Without a record (a folder row and no row included) it is
            // the source's 0, whatever the chart maximum; with one, the
            // chart maximum when known.
            // Source: SF-020
            Self::MaxEx => "!selected.played || selected.max_ex_valid",
            Self::Plays | Self::MaxCombo | Self::Clears | Self::Fails | Self::ScoreCount(_) => {
                "selected.played"
            }
            Self::Rate(_) => "selected.play_notes_valid",
            // The source's point score and judge counts read 0 without a
            // score (`ScoreDataProperty.java:90-91`, `MainState.java:141-144`).
            Self::Point | Self::Count(_) => "true",
            Self::Notes | Self::BpmMax | Self::BpmMin | Self::LengthMin | Self::LengthSec => {
                "selected.summary"
            }
            Self::Level => "cursor.chart",
            // The source's song information exists on a chart row only
            // (`IntegerPropertyFactory.java:167-173, 319-395`).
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
            // A duration needs the chart's tempo in Classic.
            Self::Duration | Self::Green => "settings.floating",
        }
    }
}

/// The selection number `id` (`main_state.number` and a value's `ref`).
pub(crate) fn number(id: i32) -> Option<Class<SelValue>> {
    use Class::{Bridge, Omit};
    Some(match id {
        // The ids after the first of each arm are the same property, or
        // give the same value on selection (`IntegerPropertyFactory.java`
        // at `0.8.9`: `:155-159`, `:175`, `:183`, `:187-188`, `:200-201`,
        // `:231`, `:237`).
        71 | 101 | 150 | 171 => Bridge(SelValue::Ex),
        // EX less the paced best (152, 172) or the paced rival (108, 128,
        // 153) (`:186`, `:192`, `:197-198`, `:232`, `:702-710`): both are
        // 0 on selection, whatever best or target the player has. Only
        // play and result set the best and the rival's score
        // (`ScoreDataProperty.setTargetScore`,
        // `play/BMSPlayer.java:443-454`, `result/MusicResult.java:343`),
        // and tapestry has no rival (docs/stage3.md §1, Out).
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
        // The display offset (the source's judge timing, of the same
        // sign), the system, key and background volumes
        // (`IntegerPropertyFactory.java:122-124`), and Floating's travel
        // duration and its green number.
        12 => Bridge(SelValue::DisplayOffset),
        57 => Bridge(SelValue::SystemVolume),
        58 => Bridge(SelValue::KeyVolume),
        59 => Bridge(SelValue::BackgroundVolume),
        312 => Bridge(SelValue::Duration),
        313 => Bridge(SelValue::Green),
        // The application's readouts: the presents per second, the local
        // date and time and the uptime (`IntegerPropertyFactory.java:98-107`).
        20..=29 => Bridge(SelValue::App(u8::try_from(id - 20).ok()?)),
        // The best max combo, of any counted play: one property
        // (`IntegerPropertyFactory.java:131`, `:182`, `:234`, `:627-631`).
        75 | 105 | 174 => Bridge(SelValue::MaxCombo),
        // Clears and plays less them (`:140-152`).
        78 => Bridge(SelValue::Clears),
        79 => Bridge(SelValue::Fails),
        // The score's counts, hidden without a score (`:500-504`), and
        // their whole percent of its notes, hidden without notes
        // (`:505-511`).
        80..=84 => Bridge(SelValue::ScoreCount(u8::try_from(id - 80).ok()?)),
        85..=89 => Bridge(SelValue::Rate(u8::try_from(id - 85).ok()?)),
        // The point score (`:174`; `ScoreDataProperty.java:75-78`).
        100 => Bridge(SelValue::Point),
        // The judge counts, 0 without a score (`:444-467`, `:512-519`;
        // `MainState.java:141-144`): PERFECT to POOR, the early and late
        // pairs, MISS (the empty POORs) and its splits, the early and late
        // totals, then BAD and POOR, POOR and MISS, and all three.
        110..=114 => Bridge(SelValue::Count(u8::try_from(id - 110).ok()?)),
        410..=419 => Bridge(SelValue::Count(u8::try_from(id - 410 + 8).ok()?)),
        420 => Bridge(SelValue::Count(5)),
        421 => Bridge(SelValue::Count(18)),
        422 => Bridge(SelValue::Count(19)),
        423 => Bridge(SelValue::Count(6)),
        424 => Bridge(SelValue::Count(7)),
        425..=427 => Bridge(SelValue::Count(u8::try_from(id - 425 + 20).ok()?)),
        // The player's totals over every counted play, every chart and
        // preset, as the source's player data (`:94-120`): drawn on every
        // row kind, as the source's have no condition.
        17..=19 | 30..=37 | 333 => {
            Bridge(SelValue::Player(super::super::property::player_field(id)?))
        }
        // The scan's preview numbers (`IntegerPropertyFactory.java:167-173,
        // 319-395`): the counts by kind, the peak, end and average
        // densities with their hundredths, the TOTAL and the MAIN tempo.
        350..=353 => Bridge(SelValue::Info(u8::try_from(id - 350).ok()?)),
        360 => Bridge(SelValue::Info(4)),
        361 => Bridge(SelValue::PeakHundredths),
        362..=365 => Bridge(SelValue::Info(u8::try_from(id - 362 + 5).ok()?)),
        368 => Bridge(SelValue::Info(9)),
        92 => Bridge(SelValue::MainBpm),
        // Session statistics; rivals and IR; the mines, which the
        // source's number has no value for (`:42-48`).
        179 | 180 | 227 | 241 | 271 | 283 | 284 | 354 | 380..=384 => Omit,
        _ => return None,
    })
}

/// What `main_state.number(id)` reads on selection while the bridge of
/// [`number`]'s `id` is unavailable ([`SelValue::availability`] false):
/// the source's value of the property with no score data, no song data
/// or no folder under the cursor (`IntegerPropertyFactory.java` at
/// `0.8.9`, `IPF` below; `ScoreDataProperty.java`, `SDP`), whatever it
/// is, `Integer.MIN_VALUE` or 0. The runtime's bridge
/// ([`crate::lua::runtime::Screen::number`]) and a lowered callback's read
/// ([`crate::import::callback`]) both take it from here. `None` for an id
/// whose bridge is always available or that is not bridged.
// Source: SF-020
pub(crate) fn absent_number(id: i32) -> Option<i32> {
    const MIN: i32 = i32::MIN;
    Some(match id {
        // The current EX score with no score data (`IPF:126`, `:175`,
        // `:231`, through `:606-616`).
        71 | 101 | 171 => MIN,
        // The best score, `SDP.bestscore`: 0 unless play or result set it
        // (`IPF:195`, `:618-625`; `SDP:15`, `:155-156`), never on selection.
        150 => 0,
        // The largest EX score: 0 with no score data (`IPF:127-129`).
        72 => 0,
        // The best's BP with no score (`IPF:132`, `:237`, `:644-657`).
        76 | 177 => MIN,
        // Plays, clears and fails with no score (`IPF:133-153`).
        77..=79 => MIN,
        // The best max combo with no score (`IPF:131`, `:182`, `:234`,
        // `:627-642`).
        75 | 105 | 174 => MIN,
        // The score's counts with no score (`IPF:500-504`).
        80..=84 => MIN,
        // Their whole percent with no score or no notes (`IPF:505-511`).
        85..=89 => MIN,
        // The score rates with no score data (`IPF:176-181`, `:187-188`,
        // `:200-201`, `:690-700`).
        102 | 103 | 115 | 116 | 155 | 156 => MIN,
        // The EX score to the next rank of no score: its notes and EX 0,
        // its rate 1, so the first rank not reached gives
        // `⌈0 − 1 · 0⌉` (`IPF:199`; `SDP:64-67`, `:94`, `:100-109`).
        154 => 0,
        // The chart's notes, BPMs, level and length with no song data
        // (`IPF:130`, `:154-166`, `:183`, `:473-478`, `:562-584`).
        74 | 106 | 90 | 91 | 45..=49 | 96 | 1163 | 1164 => MIN,
        // A folder's charts with no folder under the cursor
        // (`IPF:289`, `:1486-1507`).
        300 => MIN,
        // The song information with none (`IPF:167-173`, `:319-395`).
        92 | 350..=353 | 360..=365 | 368 => MIN,
        // The duration and its green number with no selected play config
        // (`IPF:292-318`).
        312 | 313 => MIN,
        _ => return None,
    })
}

/// A selection text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelText {
    /// The cursor's row and chart, as the chart fields read on selection.
    Field(TextField),
    Screen(SelectionText),
    /// A target's name.
    Target(TargetName),
}

/// The selection text `id`.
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
        // The chosen target's name, and the ten before (200 the tenth,
        // 209 the first) and after it (210 the first, 219 the tenth)
        // (`StringPropertyFactory.java:86-88` at `0.8.9`).
        3 => Bridge(SelText::Target(TargetName::Chosen)),
        // Source: SF-023
        200..=209 => Bridge(SelText::Target(TargetName::Before(
            u8::try_from(210 - id).ok()?,
        ))),
        210..=219 => Bridge(SelText::Target(TargetName::After(
            u8::try_from(id - 209).ok()?,
        ))),
        // Rivals, IR, rankings and courses.
        1 | 120..=124 | 150..=154 | 1020 => Omit,
        _ => return None,
    })
}

/// A selection option's bridge: an expression over the selection schema,
/// or a constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelOption {
    Expr(&'static str),
    Constant(bool),
}

/// The rank conditions' expressions, by the source's id less 200 (and
/// 300): AAA first, the rank index counting down from 7.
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

/// The selected row's lamp conditions: the cursor on a chart, its lamp
/// the [`skin_model::LampKey`] index.
const LAMPS: [&str; 10] = [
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
];

/// The lamp condition of [`skin_model::LampKey`] index `k`.
fn lamp(k: usize) -> SelOption {
    SelOption::Expr(LAMPS.get(k).copied().unwrap_or("false"))
}

/// The judgment class conditions of 180 to 184 by id less 180, play's form
/// over the selected chart's class (`BooleanPropertyFactory.java:
/// 448-452`, read per frame on this screen, `:219`, `:256`): 180 under its
/// validity, since a row with no class, or no chart, reads 0.
const JUDGE_CLASSES: [&str; 5] = [
    "selected.judge_class_valid && selected.judge_class == 0",
    "selected.judge_class == 1",
    "selected.judge_class == 2",
    "selected.judge_class == 3",
    "selected.judge_class == 4",
];

/// The judgment class condition of the source's class offset `k` (0 for
/// very hard).
fn judge_class(k: i32) -> SelOption {
    let k = usize::try_from(k).unwrap_or(usize::MAX);
    SelOption::Expr(JUDGE_CLASSES.get(k).copied().unwrap_or("false"))
}

/// The rank condition of the source's rank offset `k` (0 for AAA).
fn rank(k: i32) -> SelOption {
    let k = usize::try_from(k).unwrap_or(usize::MAX);
    SelOption::Expr(RANKS.get(k).copied().unwrap_or("false"))
}

/// The selection option `id` (positive): a built-in boolean property of
/// the source's factory.
pub(crate) fn option(id: i32) -> Option<Class<SelOption>> {
    use Class::Bridge;
    use SelOption::{Constant, Expr};
    Some(Bridge(match id {
        1 => Expr("cursor.folder || cursor.all"),
        // Every listed chart is 7-key (S10-09c D1).
        2 | 5 | 160 => Expr("cursor.chart"),
        21 => Expr("on(panel1)"),
        22 => Expr("on(panel2)"),
        23 => Expr("on(panel3)"),
        // The BGA setting as the option panels leave it, read each frame
        // (`BooleanPropertyFactory.java:392-393` at `0.8.9`).
        40 => Expr("!settings.bga_shown"),
        41 => Expr("settings.bga_shown"),
        // The selected row's lamp (docs/stage3.md S10-09d, D7): 100 no
        // play, 101 failed, 1101 the assist-easy gauge's clear, 102 easy,
        // 103 normal, 104 hard, 1102 ex-hard, 105 a full combo, 1103
        // PERFECT, 1104 MAX; 1100 is never met.
        100 => lamp(0),
        101 => lamp(1),
        1101 => lamp(2),
        102 => lamp(3),
        103 => lamp(4),
        104 => lamp(5),
        1102 => lamp(6),
        105 => lamp(7),
        1103 => lamp(8),
        1104 => lamp(9),
        1100 => Constant(false),
        // Other modes are not listed.
        161..=164 | 1160 | 1161 => Constant(false),
        // The cursor's chart's BGA flag, from its library entry; neither
        // holds on another row, as the source's with no song data
        // (`BooleanPropertyFactory.java:255-265`, `:435-436` at `0.8.9`).
        170 => Expr("cursor.chart && !selected.bga"),
        171 => Expr("selected.bga"),
        176 => Expr("selected.summary && !selected.bpm_change"),
        177 => Expr("selected.bpm_change"),
        // The cursor's chart's `#TEXT` and STOP facts, from its library
        // entry, guarded by its summary as 176 and 177 are (design.md
        // "Rendering and Skins", chart metadata).
        174 => Expr("selected.summary && !selected.text"),
        175 => Expr("selected.text"),
        1177 => Expr("selected.stop"),
        // The selected chart's judgment class, from its library entry.
        180..=184 => judge_class(id - 180),
        // The cursor's chart's stage file and banner, as the selection's
        // table holds them, false while it is not current (as the source's
        // null image reads while its loader runs); no back image
        // (`BooleanPropertyFactory.java:219`, `:529-540` at `0.8.9`).
        190 => Expr("!selected.stagefile"),
        191 => Expr("selected.stagefile"),
        192 => Expr("!selected.banner"),
        193 => Expr("selected.banner"),
        200..=207 => rank(id - 200),
        300..=307 => rank(id - 300),
        // Offline: no IR, no rivals.
        50 | 624 => Constant(true),
        197 | 1205 => Expr("selected.replay.1"),
        1197 | 1206 => Expr("selected.replay.2"),
        1200 | 1207 => Expr("selected.replay.3"),
        1203 | 1208 => Expr("selected.replay.4"),
        // No grade rows, courses, IR or option-specific clear history on
        // selection.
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

/// The selection timer `id`: a slot of the selection schema.
pub(crate) fn timer(id: i32) -> Option<u16> {
    Some(match id {
        11 => selection_timer::CHANGE,
        21 => selection_timer::PANEL1,
        22 => selection_timer::PANEL2,
        23 => selection_timer::PANEL3,
        _ => return None,
    })
}

/// The selector of image index 370, the selected row's own clear type as
/// the source's lamp index (docs/stage3.md S10-09d, D7): its
/// [`skin_model::LampKey`] index, past the assist-option clear (2) from
/// assist-easy on; unavailable (−1, drawing nothing) on an unplayed chart
/// and on a row that is not a chart.
pub(crate) const CLEAR_TYPE: &str = "if cursor.chart && selected.played then \
     (if selected.lamp >= 2 then selected.lamp + 1 else selected.lamp) else -1";

/// The selection image index `id`: an image's or an image set's `ref`.
pub(crate) fn image_index(id: i32) -> Option<Class<&'static str>> {
    use Class::{Bridge, Omit};
    Some(match id {
        370 => Bridge(CLEAR_TYPE),
        // The settings: the source's sorter index (none for the
        // modification order), the displayed gauge's look, the fixed
        // hi-speed index and the covers' switches.
        12 => Bridge("settings.order"),
        40 => Bridge("settings.gauge"),
        // The lane option as the option panels leave it, numbered as the
        // play's (0 OFF to 4 S-RANDOM).
        42 => Bridge("settings.lane_option"),
        55 => Bridge("settings.fix_hispeed"),
        // The covers' switches, the hi-speed auto adjustment and the judge
        // algorithm read the selected bar's play config in the source: a
        // chart's mode's, else the mode filter's, so a folder row shows them
        // too (`skin/property/IntegerPropertyFactory.java:1216-1227`,
        // `:1261-1315`; `select/MusicSelector.java:650-669`); only 7-key
        // charts are listed, whose settings are the play options.
        330 => Bridge("if settings.sudden then 1 else 0"),
        331 => Bridge("if settings.lift then 1 else 0"),
        332 => Bridge("if settings.hidden then 1 else 0"),
        // Floating re-solves the hi-speed at the tempo at the head, as the
        // source's auto adjustment does; Classic has none.
        342 => Bridge("if settings.floating then 1 else 0"),
        // Nothing without a preset (−1).
        340 => Bridge("settings.judge_algorithm"),
        // The gauge auto shift as the failure handling: none (0) when a
        // failed play closes, continue (1) when it plays to the end
        // (`IntegerPropertyFactory.java:1111`; `play/BMSPlayer.java:654-668`).
        78 => Bridge("settings.gauge_shift"),
        // The bottom-shiftable gauge: its default, assist easy (0), which
        // the source reads only under an automatic shift tapestry has not
        // (`IntegerPropertyFactory.java:1112`; `PlayerConfig.java:175`).
        341 => Bridge("0"),
        308 => Bridge("ln_mode"),
        // Truthful constants, at the source's value for what tapestry has
        // or lacks: only 7-key charts are listed (`BEAT_7K`), and no other
        // lane option, display-timing auto adjustment or assist option
        // exists. Index 72, the BGA setting, is the session's
        // ([`crate::import::property::index_in`]).
        11 => Bridge("2"),
        43 | 54 | 75 | 301..=307 => Bridge("0"),
        // No image-index property on selection: the source's image draws
        // its entry 0.
        15 | 16 | 19 | 77 | 315..=318 => Bridge("0"),
        // The selected row's rival's clear type: the source's selection
        // reads the rival's score here, not the target's
        // (`IntegerPropertyFactory.java:1339-1342`); tapestry has no
        // rival (docs/stage3.md §1, Out).
        371 => Omit,
        _ => return None,
    })
}

/// The selection slider of `type` `ty`.
pub(crate) fn slider(ty: i32) -> Option<Class<RatioSource>> {
    use Class::Bridge;
    Some(match ty {
        1 => Bridge(RatioSource::ListPosition),
        // The source's system, key and background volumes
        // (`FloatPropertyFactory.java:261-275`).
        17 => Bridge(RatioSource::SystemVolume),
        18 => Bridge(RatioSource::KeyVolume),
        19 => Bridge(RatioSource::BackgroundVolume),
        _ => return None,
    })
}

/// The selection graph of `type` `ty`.
pub(crate) fn graph(ty: i32) -> Option<Class<RatioSource>> {
    use Class::{Bridge, Omit};
    Some(match ty {
        147 => Bridge(RatioSource::ExRate),
        // The best EX play's PERFECT to POOR over its own notes, where the
        // source divides by the chart's (`FloatPropertyFactory.java:303-307`,
        // `:542-561`), and the best max combo over the chart's notes
        // (`:155-176`, `:308`).
        140..=144 => Bridge(RatioSource::JudgeRate(u8::try_from(ty - 140).ok()?)),
        145 => Bridge(RatioSource::ComboRate),
        17 => Bridge(RatioSource::SystemVolume),
        18 => Bridge(RatioSource::KeyVolume),
        19 => Bridge(RatioSource::BackgroundVolume),
        // Folder distributions.
        -2 | -1 => Omit,
        _ => return None,
    })
}

/// The selection event `id`: an image's `act`, a `customEvents` action.
/// Each is a pointer target that takes the press; only an N event acts.
pub(crate) fn event(id: i32) -> Option<Class<()>> {
    use Class::{Bridge, Omit};
    Some(match id {
        // Sort, play, practice, replay playback, the LN mode and the cover
        // switches.
        12 | 15 | 19 | 308 | 315..=318 | 330..=332 => Bridge(()),
        // No native contract.
        11 | 13 | 14 | 16 | 17 | 340..=342 => Omit,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use skin_model::{SELECTION, Scope, Ty, compile};

    use super::*;

    /// The class letters of the profile table (docs/stage3.md §3,
    /// Selection): N, E, D, one row per id.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum C {
        N,
        E,
        D,
        /// A truthful constant (class D with its value).
        K(i32),
    }

    /// An image index's class: a bridge that is a whole number is a
    /// constant.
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

    /// Ranges of ids with one class.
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

    /// The image indices: N, E, D (omitted) or a truthful constant `K`.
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
        (301, 307, C::K(0)),
        (308, 308, C::N),
        (315, 318, C::K(0)),
        (330, 332, C::N),
        (340, 340, C::N),
        (341, 341, C::K(0)),
        (342, 342, C::N),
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
        (308, 308, C::N),
        (315, 318, C::N),
        (330, 332, C::N),
        (340, 342, C::D),
    ];

    /// The options of the table: the needed ones and the decorative
    /// constants, each with its value where it is one.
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

    /// The judgment class options read the selected chart's class, play's
    /// form over `selected.*`: 180 under its validity, 181 to 184 bare.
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

    /// The image options read the selection's image fields, with no
    /// guard: 190 and 192 negated, 191 and 193 bare; 194 and 195 have no
    /// bridge.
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

    /// Every id of the profile table gets its class, and no other id in
    /// a wide range has one: the explicit tables are exactly the table.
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

    /// Every bridged number that can be unavailable, and only such a one,
    /// has its source's absent value: the 57 ids, 0 for 72, 150 and 154,
    /// `Integer.MIN_VALUE` for the rest.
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

    /// Every bridge compiles against the selection schema with its type.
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

    /// The player's totals read as their fields, on every row kind (their
    /// availability is `true`): the C8 totals (3 h 25 min 45 s, 7 plays,
    /// 3 clears, PERFECT to POOR 101 to 505), then 2 147 483 647 s, where
    /// 17 reads 596 523, 18 the minutes 14 and 19 the seconds 7.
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
