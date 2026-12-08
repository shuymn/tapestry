//! The end screen: the play's summary as text lines for the bitmap font,
//! numbers from the re-evaluation of the saved record (`ReEvaluate`), in a
//! fixed layout with the result screen's view of it (design.md "Play
//! Lifecycle"): the preset strip, what the view shows, its coverage, the
//! viewed file's error and the latest notices. The view's early/late
//! counts are lines of their own, and the gauge cells sit on the rows the
//! renderer draws their colour squares beside
//! ([`render::RESULT_GAUGE_ROW`]).

use std::sync::Arc;
use std::time::Duration;

use game::{
    AbortCause, Chain, EntryId, Notice, PlayEnd, PlayReport, PresetFileError, ResultGraphs,
    ResultScreen, ShelfError, Timing, Tuning, ViewEntry, ViewStatus, ViewSummary,
};
use replay::verify::Coverage;
use rules::{GaugeValue, RulePreset};

use crate::render_side::EndPage;

/// How long loading took, shown on the end screen (design.md "Latency
/// Figures").
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadTimes {
    /// From the start of loading to the first play's first frame.
    pub first: Option<Duration>,
    /// From the latest retry's receipt to its play's first frame.
    pub retry: Option<Duration>,
}

/// A play's audio queue, for the end screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueLine {
    /// Periods the play queued, when the output said.
    pub played: Option<u32>,
    /// Its underruns from chart time 0 on, after READY.
    pub steady_underruns: u64,
    /// Periods the next play queues.
    pub next: u32,
}

/// The periods the next play will actually queue: the choice, as far as the
/// output's queue holds (`most`, when it says), so the end screen never
/// promises more than the output can keep.
pub fn next_queue(choice: u32, most: Option<u32>) -> u32 {
    most.map_or(choice, |m| choice.min(m))
}

/// The audio queue line: what the play queued, its underruns after
/// READY, and the next play's queue when it differs.
pub fn queue_line(q: QueueLine) -> String {
    let played = q.played.map_or_else(|| "N/A".to_owned(), |p| p.to_string());
    let mut line = format!(
        "AUDIO QUEUE {played} PERIODS, {} UNDERRUNS AFTER READY",
        q.steady_underruns
    );
    if q.played != Some(q.next) {
        line.push_str(&format!(": {} FROM THE NEXT PLAY", q.next));
    }
    line
}

/// The names of the keys bound to retry and quit, for the end screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hints {
    /// The retry key.
    pub retry: String,
    /// The quit key.
    pub quit: String,
}

impl Hints {
    /// The names of the keys with these scan codes.
    pub fn new(retry: Option<u32>, quit: Option<u32>) -> Self {
        Self {
            retry: key_name(retry),
            quit: key_name(quit),
        }
    }
}

/// A keyboard scan code's name in the bitmap font: the keys a system
/// control is likely bound to by name, any other by its code; an unbound
/// control is "UNBOUND".
pub fn key_name(code: Option<u32>) -> String {
    let Some(code) = code else {
        return "UNBOUND".to_owned();
    };
    let name = match code {
        0x01 => "ESCAPE",
        0x0E => "BACKSPACE",
        0x0F => "TAB",
        0x1C => "ENTER",
        0x39 => "SPACE",
        0x3B..=0x44 => return format!("F{}", code - 0x3A),
        0x57 => "F11",
        0x58 => "F12",
        0xE01C => "NUMPAD ENTER",
        0xE053 => "DELETE",
        0xE047 => "HOME",
        0xE04F => "END",
        _ => return format!("KEY {code:04X}"),
    };
    name.to_owned()
}

/// `us` as signed milliseconds with one decimal, truncated toward zero.
pub fn ms(us: i64) -> String {
    let sign = if us < 0 { "-" } else { "+" };
    let a = us.unsigned_abs();
    format!("{sign}{}.{}", a / 1_000, a % 1_000 / 100)
}

fn cause(c: AbortCause) -> &'static str {
    match c {
        AbortCause::FocusLoss => "FOCUS LOSS",
        AbortCause::LastSourceRemoved => "LAST DEVICE REMOVED",
        AbortCause::Overflow => "INPUT OVERFLOW",
        AbortCause::Retry => "RETRY",
        AbortCause::Quit => "QUIT",
        AbortCause::Suspend => "SUSPEND",
        AbortCause::OutputFailed => "AUDIO OUTPUT FAILED",
        AbortCause::GaugeFailed => "GAUGE FAILED",
        AbortCause::ScreenFailed => "SCREEN FAILED",
        AbortCause::InputFailed => "INPUT FAILED",
        AbortCause::RestoreFailed => "AUDIO RESTORE FAILED",
    }
}

/// The line naming how a full play's fade phase ended, printed at its
/// end: the report printed at the save cannot carry it.
pub fn fade_end_line(how: game::FadeEnd) -> String {
    match how {
        game::FadeEnd::RanOut => "tail: the fade ran out".to_owned(),
        game::FadeEnd::Skipped => "tail: the fade was skipped".to_owned(),
        game::FadeEnd::Cut(c) => format!("tail: the fade was cut by {}", cause(c)),
    }
}

/// The line naming why the record is incomplete, if it is.
fn incomplete_line(i: replay::Incomplete) -> Option<String> {
    let why: Vec<&str> = [
        (i.overflow, "OVERFLOW"),
        (i.source_limit, "SOURCE LIMIT"),
        (i.suspend, "SUSPEND"),
        (i.input_failed, "INPUT FAILED"),
    ]
    .into_iter()
    .filter_map(|(set, name)| set.then_some(name))
    .collect();
    (!why.is_empty()).then(|| format!("RECORD INCOMPLETE: {}", why.join(", ")))
}

/// Columns a line of the bitmap screen holds (76 glyphs of 24 px from the
/// left edge at 80 px).
pub const COLUMNS: usize = 76;

/// Lines of the summary, the key hints last; the settings lines follow,
/// for 28 in all.
pub const SUMMARY_LINES: usize = 26;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    pub autoplay: bool,
    pub states: game::SlotStates,
    pub savable: bool,
    pub playback: bool,
    pub notice: Option<String>,
}

fn slots_line(slots: &Kept) -> String {
    if let Some(notice) = &slots.notice {
        return notice.clone();
    }
    let states: Vec<String> = game::ReplaySlot::ALL
        .iter()
        .zip(slots.states)
        .map(|(slot, state)| {
            let state = match state {
                game::SlotState::Empty => "-",
                game::SlotState::Held => "HELD",
                game::SlotState::Saved => "SAVED",
            };
            format!("{} {state}", slot.number())
        })
        .collect();
    let hint = if slots.savable { "  1-4: SAVE" } else { "" };
    format!("REPLAY SLOTS {}{hint}", states.join("  "))
}

pub fn slot_error_text(e: &game::SlotError) -> &'static str {
    match e {
        game::SlotError::Empty(_) => "the slot is empty",
        game::SlotError::Link(_) => "a link is in the way",
        game::SlotError::NotAFile(_) => "not a regular file",
        game::SlotError::TooLarge(_) => "the record is too large",
        game::SlotError::Io(_) => "the slot cannot be read or written",
        game::SlotError::Decode(_) => "the record cannot be decoded",
        game::SlotError::Verify(_) => "the record cannot be played back",
        game::SlotError::OtherChart => "the record is another chart's",
        game::SlotError::NotFullPlay => "the record is not a full play at 1x",
        game::SlotError::NotPlayedToEnd => "the record did not play to the end",
        game::SlotError::Incomplete => "the record's input is incomplete",
    }
}

/// Columns of a gauge cell: two cells and the two spaces between them
/// fill a line.
const CELL: usize = (COLUMNS - 2) / 2;

/// `text` as the bitmap font draws it: uppercase, any character it has no
/// glyph for as `?`, and cut to `width` columns with a trailing `..`.
pub fn fit(text: &str, width: usize) -> String {
    let drawn: Vec<char> = text
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c.to_ascii_uppercase()
            } else {
                '?'
            }
        })
        .collect();
    if drawn.len() <= width {
        return drawn.into_iter().collect();
    }
    let mut cut: String = drawn[..width.saturating_sub(2)].iter().collect();
    cut.push_str("..");
    cut
}

/// A preset file's error as the screens show it: the file's name and the
/// cause, never its path, which goes to the console and the log only.
pub fn preset_error_text(e: &PresetFileError) -> String {
    let name = e
        .path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    format!("{name}: {}", Chain(&e.cause))
}

/// Why the shelf cannot open, as the screens show it: by file name and
/// cause, never a path.
pub fn shelf_error_text(e: &ShelfError) -> String {
    match e {
        // The name as the file names it, only when it is a name: a value
        // that is not could be a path. The console and the log have it.
        ShelfError::Unknown(u)
            if rules::built_in(&u.0).is_some() || game::check_user_preset_name(&u.0).is_ok() =>
        {
            u.to_string()
        }
        ShelfError::Unknown(_) => {
            "the chosen preset in player.toml is not a preset name".to_owned()
        }
        ShelfError::Preset(e) => preset_error_text(e),
        ShelfError::Io { path, kind } => {
            let name = path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            format!("{name}: {kind}")
        }
    }
}

/// What the console and the log say of the view: its entry, and what it
/// shows with any error's full chain. The caller prints it again whenever
/// either changes, so a switch between two entries of one name, or a new
/// error on the same entry, is said.
pub fn view_log(screen: &ResultScreen) -> Option<(EntryId, String)> {
    let entry = screen.viewed()?;
    let what = match screen.status() {
        ViewStatus::Ready(s) if s.as_played => "as played".to_owned(),
        ViewStatus::Ready(s) => format!("what-if, {:?}", s.coverage),
        ViewStatus::CannotLoad(e) => format!("cannot load: {}", Chain(e)),
        ViewStatus::OverBudget { needed, budget } => {
            format!("too large to re-evaluate: {needed} bytes, budget {budget}")
        }
        ViewStatus::Failed(e) => format!("no re-evaluation: {}", Chain(e)),
        ViewStatus::NothingRecorded => "nothing recorded".to_owned(),
    };
    let mut line = format!("result: viewing {} ({what})", entry.name);
    if let Some(e) = screen.file_error() {
        line.push_str(&format!("; {}", Chain(e)));
    }
    Some((entry.id.clone(), line))
}

/// `t` in seconds with one decimal, truncated toward zero.
fn tenths(t: bms_model::TimeUs) -> String {
    let sign = if t.0 < 0 { "-" } else { "" };
    let a = t.0.unsigned_abs();
    format!("{sign}{}.{}", a / 1_000_000, a % 1_000_000 / 100_000)
}

/// `t` in seconds with three decimals.
fn seconds(t: bms_model::TimeUs) -> String {
    let sign = if t.0 < 0 { "-" } else { "" };
    let a = t.0.unsigned_abs();
    format!("{sign}{}.{:03}", a / 1_000_000, a % 1_000_000 / 1_000)
}

/// The preset strip: the entries before and after the viewed one, the
/// viewed one between `>` and `<`, and its place; `+` marks the play's own
/// preset and `!` an entry whose file has an error.
fn strip(screen: &ResultScreen) -> String {
    let entries = screen.entries();
    let n = entries.len();
    let name = |i: usize| {
        entries.get(i).map_or_else(String::new, |e: &ViewEntry| {
            let own = e.hash == Some(screen.played());
            let mut s = fit(&e.name, 18);
            if own {
                s.push('+');
            }
            if e.error.is_some() {
                s.push('!');
            }
            s
        })
    };
    let at = screen.cursor();
    let prev = (at + n - 1) % n.max(1);
    let next = (at + 1) % n.max(1);
    format!(
        "< {}  >{}<  {} >  {}/{n}",
        name(prev),
        name(at),
        name(next),
        at + 1
    )
}

/// What the view shows, on its line.
pub(crate) fn view_label(status: ViewStatus<'_>, name: &str) -> String {
    match status {
        ViewStatus::Ready(s) if s.as_played => "AS PLAYED".to_owned(),
        ViewStatus::Ready(_) => format!("WHAT-IF UNDER {name}"),
        ViewStatus::CannotLoad(e) => format!("CANNOT LOAD: {}", preset_error_text(e)),
        ViewStatus::OverBudget { .. } => format!("TOO LARGE TO RE-EVALUATE UNDER {name}"),
        ViewStatus::Failed(e) => format!("NO RE-EVALUATION: {}", Chain(e)),
        ViewStatus::NothingRecorded => "NOTHING WAS RECORDED".to_owned(),
    }
}

/// What a what-if's input covers, on its own line; blank as played.
pub(crate) fn coverage_line(status: ViewStatus<'_>) -> String {
    match status {
        ViewStatus::Ready(s) if !s.as_played => match s.coverage {
            Coverage::NoInputAfter(t) => format!("NO INPUT AFTER {} S", seconds(t)),
            Coverage::EndedMidway(t) => format!("ENDED MIDWAY AT {} S, NO CLEAR", seconds(t)),
            Coverage::Recorded => String::new(),
        },
        _ => String::new(),
    }
}

pub(crate) fn notice_line(n: &Notice) -> String {
    match n {
        Notice::Reloaded(name) => format!("{name} RELOADED"),
        Notice::NextPlayUsesIt(_) => "THE NEXT PLAY USES IT".to_owned(),
        Notice::Removed(name) => format!("{name}: REMOVED"),
        Notice::Failed(e) | Notice::ListingFailed(e) => preset_error_text(e),
    }
}

/// The gauge cells: `width` columns each, the listed gauges in the list's
/// order, each named by the viewed preset with its name cut to fit, a
/// failed survival gauge with when it failed; the gauges not listed as a
/// count after them.
fn gauge_cells(s: &ViewSummary, preset: Option<&RulePreset>, width: usize) -> Vec<String> {
    let mut cells: Vec<String> = s
        .gauges
        .iter()
        .flatten()
        .map(|g| {
            let i = usize::from(g.gauge);
            let id = preset
                .and_then(|p| p.gauges.get(i))
                .map_or_else(|| format!("GAUGE {}", i + 1), |r| r.id.clone());
            let v = g.value.0;
            let default = if g.started_at_default { " (DEF)" } else { "" };
            let end = match (g.cleared, g.failed_at) {
                (true, _) => "CLEAR".to_owned(),
                (false, Some(t)) => format!("FAIL {}S", tenths(t)),
                (false, None) => "NOT CLEAR".to_owned(),
            };
            let rest = format!(
                " {}.{:03}% {end}{default}",
                v / GaugeValue::PERCENT,
                v % GaugeValue::PERCENT / 100,
            );
            let room = width.saturating_sub(rest.len());
            fit(&format!("{}{rest}", fit(&id, room)), width)
        })
        .collect();
    if s.more_gauges > 0 {
        cells.push(format!("+{} MORE", s.more_gauges));
    }
    cells
}

/// The early/late lines: the totals, the tally's FAST and SLOW (PERFECT
/// left out, empty POORs in), with the presses exactly on time and the
/// speed when it is not 100 %; then the tally's early and late counts of
/// each judgment, PERFECT included.
fn timing_lines(tally: &eval::Tally, t: &Timing, speed: bms_model::Speed) -> [String; 2] {
    let (e, l) = (&tally.early, &tally.late);
    let mut totals = format!(
        "EARLY {}  LATE {}  (NOT PERFECT)  ON TIME {}",
        tally.fast(),
        tally.slow(),
        t.exact
    );
    if speed != bms_model::Speed::NORMAL {
        totals.push_str(&format!("  AT {}% SPEED", speed.twentieths() * 5));
    }
    let split = format!(
        "PF {}/{} GR {}/{} GD {}/{} BD {}/{} PR {}/{}",
        e.perfect, l.perfect, e.great, l.great, e.good, l.good, e.bad, l.bad, e.poor, l.poor
    );
    let split = if split.len() + 4 <= COLUMNS {
        format!("E/L {split}")
    } else {
        split
    };
    [totals, split]
}

/// The end screen's summary: [`SUMMARY_LINES`] lines in a fixed layout, each
/// cut to [`COLUMNS`], the view of `screen` among them. `input_offset_us`
/// is the input offset the play used, to which the recommendation adds the
/// median deviation; whether the play matches the live stream and the
/// recommendation stay the play's own, whatever is viewed. An autoplay
/// play or a playback says it was not saved in place of the saved line and
/// recommends no input offset: its deviations say nothing about the
/// player's.
pub fn lines(
    report: &PlayReport,
    screen: &ResultScreen,
    input_offset_us: i64,
    times: LoadTimes,
    queue: QueueLine,
    hints: &Hints,
    slots: &Kept,
) -> Vec<String> {
    let viewed = screen.viewed();
    let name = viewed.map_or(String::new(), |e| e.name.clone());
    let status = screen.status();
    let mut l = vec![String::new(); SUMMARY_LINES];
    let mut set = |i: usize, text: String| {
        if let Some(line) = l.get_mut(i) {
            *line = fit(&text, COLUMNS);
        }
    };
    set(
        0,
        match report.end {
            PlayEnd::Completed => "RESULT: PLAYED TO END".to_owned(),
            PlayEnd::Aborted(c) => format!("RESULT: ENDED MIDWAY ({})", cause(c)),
        },
    );
    set(1, strip(screen));
    set(2, view_label(status, &name));
    set(3, coverage_line(status));
    if let Some(e) = screen.file_error() {
        set(4, format!("FILE DID NOT RELOAD: {}", preset_error_text(e)));
    }
    for (i, n) in screen.notices().enumerate() {
        set(5 + i, notice_line(n));
    }
    if let Some(e) = &report.reload_error {
        set(
            7,
            format!(
                "THIS PLAY USED THE PREVIOUS {}: {}",
                report.preset.id,
                preset_error_text(e)
            ),
        );
    }
    if let ViewStatus::Ready(s) = status {
        let t = &s.tally;
        let c = &t.counts;
        set(
            8,
            format!(
                "PERFECT {}  GREAT {}  GOOD {}  BAD {}  POOR {}",
                c.perfect, c.great, c.good, c.bad, c.poor
            ),
        );
        set(
            9,
            format!(
                "EX SCORE {}  MAX COMBO {}  BP {}  EMPTY POOR {}",
                t.ex_score, t.max_combo, t.bp, t.empty_poor
            ),
        );
        let speed = report
            .record
            .as_ref()
            .map_or(bms_model::Speed::NORMAL, |r| r.speed);
        let [totals, split] = timing_lines(t, &s.graphs.timing, speed);
        set(10, totals);
        set(11, split);
    }
    // The play's best, under the preset it was played with, named, whatever
    // is viewed.
    if let Some(best) = &report.best {
        set(
            12,
            format!(
                "{} {}",
                report.preset.id,
                crate::bests::best_line(best, &report.preset)
            ),
        );
    }
    if let ViewStatus::Ready(s) = status {
        let preset = viewed.and_then(|e| e.preset.as_deref());
        for (row, pair) in gauge_cells(s, preset, CELL).chunks(2).enumerate() {
            let line = match pair {
                [left, right] => format!("{left:<CELL$}  {right}"),
                _ => pair.concat(),
            };
            set(render::RESULT_GAUGE_ROW + row, line);
        }
    }
    let summary = report.result.as_ref();
    if let Some(s) = summary {
        set(
            16,
            if s.matches_live {
                "RE-EVALUATION MATCHES THE LIVE PLAY"
            } else {
                "RE-EVALUATION DIFFERS FROM THE LIVE PLAY"
            }
            .to_owned(),
        );
    }
    if let Some(s) = summary.filter(|_| !slots.autoplay && !slots.playback) {
        set(
            17,
            match s.recommended_offset {
                Some(r) => format!(
                    "RECOMMENDED INPUT OFFSET {} MS (NOW {} MS)",
                    ms(input_offset_us.saturating_add(r.median.0)),
                    ms(input_offset_us)
                ),
                None => format!(
                    "RECOMMENDED INPUT OFFSET: NEEDS {} JUDGED PRESSES",
                    game::MIN_OFFSET_SAMPLES
                ),
            },
        );
        if let Some(r) = s.recommended_offset {
            set(
                18,
                format!(
                    "  MEDIAN DEVIATION {} MS, SPREAD {} MS, {} PRESSES",
                    ms(r.median.0),
                    ms(r.spread.0),
                    r.samples
                ),
            );
        }
    }
    if let Some(line) = report
        .record
        .as_ref()
        .and_then(|rec| incomplete_line(rec.status.incomplete))
    {
        set(19, line);
    }
    match &report.saved {
        Some(Ok(r)) => {
            let name = r
                .path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            set(20, format!("SAVED AS RECORD {name}"));
        }
        Some(Err(e)) => set(20, format!("NOT SAVED: {}", Chain(e))),
        None if slots.autoplay => set(20, "AUTOPLAY: NOT SAVED".to_owned()),
        None if slots.playback => set(20, "REPLAY: NOT SAVED".to_owned()),
        None => {}
    }
    let failures: Vec<String> = report
        .output_error
        .map(|e| format!("AUDIO: {e}"))
        .into_iter()
        .chain(report.input_error.map(|e| format!("INPUT: {e}")))
        .collect();
    set(21, failures.join("  "));
    set(22, queue_line(queue));
    let ms = |d: Option<Duration>| d.map_or_else(|| "-".to_owned(), |d| d.as_millis().to_string());
    set(
        23,
        format!("LOAD {} MS  RETRY {} MS", ms(times.first), ms(times.retry)),
    );
    set(SUMMARY_LINES - 2, slots_line(slots));
    set(
        SUMMARY_LINES - 1,
        format!(
            "{}: RETRY  {}: BACK  LEFT/RIGHT: PRESET",
            hints.retry, hints.quit
        ),
    );
    l
}

/// The graphs the view shows: the viewed summary's, shared with the
/// result screen's cache; none when the view shows no summary (nothing
/// recorded, a file that cannot load, too large, no re-evaluation).
pub fn view_graphs(screen: &ResultScreen) -> Option<Arc<ResultGraphs>> {
    match screen.status() {
        ViewStatus::Ready(s) => Some(Arc::clone(&s.graphs)),
        _ => None,
    }
}

/// The hi-speed as the end screen shows it: the active multiplier in
/// hundredths, the mode, the green number at the attempt's reference tempo
/// and, in Floating, the target green number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpeedLine {
    /// The active `H` in hundredths, rounded half up; `None` while unknown.
    pub hispeed_x100: Option<u64>,
    /// Whether the mode is Floating.
    pub floating: bool,
    /// The green number, rounded half up; `None` while unknown.
    pub green: Option<u64>,
    /// The target green number G.
    pub target: u32,
}

impl SpeedLine {
    /// The line of the adjustments' `snapshot`, its green number at the
    /// playback tempo `reference`: each value rounded half up from its
    /// exact ratio, widened, as the native projection rounds
    /// ([`game::readouts`]), so a valid exact gain never overflows.
    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn of(
        snapshot: &game::adjustment::PresentationSnapshot,
        reference: Option<game::Ratio>,
    ) -> Self {
        let h = snapshot.options.hispeed();
        let covers = snapshot.options.covers();
        let half_up = |n: u128, d: u128| u64::try_from((2 * n + d) / (2 * d)).ok();
        let hispeed_x100 = snapshot
            .hispeed
            .and_then(|x| half_up(100 * u128::from(x.num()), u128::from(x.den())));
        // The native duration's exact ratio, its green number 3/5 of it.
        let green = game::readouts::variant(
            covers.sudden.effective(),
            covers.lift.effective(),
            reference,
            snapshot.hispeed,
        )
        .and_then(|t| half_up(3 * u128::from(t.num()), 5 * u128::from(t.den())));
        Self {
            hispeed_x100,
            floating: h.mode == game::SpeedMode::Floating,
            green,
            target: h.green_target,
        }
    }
}
/// The end screen's page to draw: `base` (the summary's lines and the
/// view's graphs, which a settings change keeps) with the settings lines of
/// `t` and `speed` under its lines.
pub fn with_settings(base: &EndPage, t: Tuning, speed: SpeedLine) -> EndPage {
    let mut page = base.clone();
    page.lines.extend(settings_lines(t, speed));
    page
}

/// The settings keys and their values, under the summary, on the two lines
/// left: the input offset with its keys always among them. The input offset
/// applies from the next play (design.md "Offset Changes and the
/// Watermark") of devices; autoplay plays with 0 whatever it is.
pub fn settings_lines(t: Tuning, speed: SpeedLine) -> Vec<String> {
    let unknown = || "-".to_owned();
    let hispeed = speed
        .hispeed_x100
        .map_or_else(unknown, |x| format!("{}.{:02}", x / 100, x % 100));
    let green = speed.green.map_or_else(unknown, |g| g.to_string());
    let (mode, target) = if speed.floating {
        ("FLOATING", format!(" (TARGET {})", speed.target))
    } else {
        ("CLASSIC", String::new())
    };
    // The volumes keep their room: a long hi-speed part is what shortens.
    let volumes = format!(
        "  F3/F4 KEY {}% BG {}%",
        t.key.percent, t.background.percent
    );
    let speed = format!("F1/F2 HI-SPEED {hispeed} {mode} GREEN {green}{target}");
    vec![
        fit(&speed, COLUMNS.saturating_sub(volumes.len())) + &volumes,
        fit(
            &format!(
                "F5/F6 DISPLAY {} MS  F7/F8 INPUT {} MS (NEXT PLAY)  F9 OVERLAY",
                ms(t.display_offset_us),
                ms(t.input_offset_us)
            ),
            COLUMNS,
        ),
    ]
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;

    use bms_model::{ChartBuilder, Lane, TimeUs};
    use std::sync::Arc;

    use game::{GaugeEnd, Notice, ResultScreen, SHOWN_GAUGES, ViewStatus, ViewSummary};
    use replay::verify::Coverage;
    use rules::GaugeValue;

    use super::{COLUMNS, Hints, LoadTimes, QueueLine, SUMMARY_LINES, fade_end_line, key_name, ms};

    /// The fade phase's end line names how it ended, a cut with its cause.
    #[test]
    fn the_fade_end_line_names_its_end_and_cause() {
        use game::{AbortCause, FadeEnd};
        assert_eq!(fade_end_line(FadeEnd::RanOut), "tail: the fade ran out");
        assert_eq!(
            fade_end_line(FadeEnd::Skipped),
            "tail: the fade was skipped"
        );
        assert_eq!(
            fade_end_line(FadeEnd::Cut(AbortCause::FocusLoss)),
            "tail: the fade was cut by FOCUS LOSS"
        );
    }

    #[test]
    fn key_names_follow_the_scan_code() {
        assert_eq!(key_name(Some(0x0E)), "BACKSPACE");
        assert_eq!(key_name(Some(0x01)), "ESCAPE");
        assert_eq!(key_name(Some(0x3B)), "F1");
        assert_eq!(key_name(Some(0x44)), "F10");
        assert_eq!(key_name(Some(0x2C)), "KEY 002C");
        assert_eq!(key_name(None), "UNBOUND");
    }

    /// The hi-speed line rounds each exact value widened: a valid gain
    /// with large terms (150.0000000000000001 BPM, target 300) shows 3.20
    /// and green 300, not an overflow.
    #[test]
    fn the_speed_line_rounds_large_exact_terms() {
        let bpm = game::Ratio::new(1_500_000_000_000_000_001, 10_000_000_000_000_000).unwrap();
        let covers = game::Covers::default();
        let h = game::solve(bpm, 300, &covers).unwrap();
        let snapshot = game::adjustment::PresentationSnapshot {
            options: game::PlayOptions::default(),
            hispeed: Some(h),
            target: None,
            display_offset_us: 0,
            adjusting: false,
            generation: 0,
            sequence: 1,
            epoch: 1,
            scratch: game::ScratchInput::NONE,
        };
        assert_eq!(
            super::SpeedLine::of(&snapshot, Some(bpm)),
            super::SpeedLine {
                hispeed_x100: Some(320),
                floating: true,
                green: Some(300),
                target: 300,
            }
        );
    }
    #[test]
    fn settings_lines_show_each_value_and_its_keys() {
        let t = game::Tuning {
            system: game::Volume {
                percent: 100,
                intent: false,
            },
            key: game::Volume {
                percent: 35,
                intent: false,
            },
            background: game::Volume {
                percent: 40,
                intent: false,
            },
            display_offset_us: -2_000,
            input_offset_us: 4_000,
        };
        let floating = super::SpeedLine {
            hispeed_x100: Some(320),
            floating: true,
            green: Some(300),
            target: 300,
        };
        assert_eq!(
            super::settings_lines(t, floating),
            [
                "F1/F2 HI-SPEED 3.20 FLOATING GREEN 300 (TARGET 300)  F3/F4 KEY 35% BG 40%",
                "F5/F6 DISPLAY -2.0 MS  F7/F8 INPUT +4.0 MS (NEXT PLAY)  F9 OVERLAY",
            ]
        );
        let classic = super::SpeedLine {
            hispeed_x100: Some(256),
            floating: false,
            green: Some(150),
            target: 300,
        };
        assert_eq!(
            super::settings_lines(t, classic)[0],
            "F1/F2 HI-SPEED 2.56 CLASSIC GREEN 150  F3/F4 KEY 35% BG 40%"
        );
        assert_eq!(
            super::settings_lines(t, super::SpeedLine::default())[0],
            "F1/F2 HI-SPEED - CLASSIC GREEN -  F3/F4 KEY 35% BG 40%"
        );
    }

    /// The volumes always show whole, both at 100 %, however long the
    /// hi-speed part is: the line stays within the columns and the
    /// hi-speed part is what shortens.
    #[test]
    fn the_volumes_fit_the_widest_settings_line() {
        let full = game::Volume {
            percent: 100,
            intent: true,
        };
        let t = game::Tuning {
            system: full,
            key: full,
            background: full,
            display_offset_us: -1_000_000,
            input_offset_us: -1_000_000,
        };
        let widest = super::SpeedLine {
            hispeed_x100: Some(2_000),
            floating: true,
            green: Some(1_234_567),
            target: 6_000,
        };
        let lines = super::settings_lines(t, widest);
        assert_eq!(lines[0].len(), super::COLUMNS, "{}", lines[0]);
        assert!(
            lines[0].ends_with("..  F3/F4 KEY 100% BG 100%"),
            "{}",
            lines[0]
        );
        for line in &lines {
            assert!(line.len() <= super::COLUMNS, "{line}");
        }
    }

    /// The queue line says what the play queued and, when the next play
    /// queues another number, that number.
    #[test]
    fn the_queue_line_names_the_next_play_only_when_it_changes() {
        let line = |played, steady_underruns, next| {
            super::queue_line(super::QueueLine {
                played,
                steady_underruns,
                next,
            })
        };
        assert_eq!(
            line(Some(2), 0, 2),
            "AUDIO QUEUE 2 PERIODS, 0 UNDERRUNS AFTER READY"
        );
        assert_eq!(
            line(Some(2), 4, 3),
            "AUDIO QUEUE 2 PERIODS, 4 UNDERRUNS AFTER READY: 3 FROM THE NEXT PLAY"
        );
        assert_eq!(
            line(Some(3), 7, 3),
            "AUDIO QUEUE 3 PERIODS, 7 UNDERRUNS AFTER READY"
        );
        assert_eq!(
            line(None, 1, 3),
            "AUDIO QUEUE N/A PERIODS, 1 UNDERRUNS AFTER READY: 3 FROM THE NEXT PLAY"
        );
    }

    /// A raised choice the output cannot hold is not promised: a buffer of
    /// two periods keeps showing two.
    #[test]
    fn the_next_queue_is_what_the_output_holds() {
        assert_eq!(super::next_queue(3, Some(2)), 2);
        assert_eq!(super::next_queue(3, Some(3)), 3);
        assert_eq!(super::next_queue(2, Some(3)), 2);
        assert_eq!(super::next_queue(3, None), 3);
        let line = super::queue_line(super::QueueLine {
            played: Some(2),
            steady_underruns: 9,
            next: super::next_queue(3, Some(2)),
        });
        assert_eq!(line, "AUDIO QUEUE 2 PERIODS, 9 UNDERRUNS AFTER READY");
    }

    #[test]
    fn milliseconds_keep_the_sign_and_truncate_tenths() {
        assert_eq!(ms(0), "+0.0");
        assert_eq!(ms(3_249), "+3.2");
        assert_eq!(ms(-3_249), "-3.2");
        assert_eq!(ms(-999), "-0.9");
        assert_eq!(ms(12_000), "+12.0");
    }

    /// One tap at 1 s on lane 1.
    pub(crate) fn chart() -> bms_model::Chart {
        ChartBuilder::new(150_000)
            .tap(Lane::new(1).unwrap(), TimeUs(1_000_000))
            .build()
            .unwrap()
    }

    const QUEUE: QueueLine = QueueLine {
        played: Some(2),
        steady_underruns: 0,
        next: 2,
    };

    fn hints() -> Hints {
        Hints::new(Some(0x0E), Some(0x01))
    }

    /// A completed play's report under `preset`, with one gauge result per
    /// preset gauge at 61.234 %, and a record of no input.
    pub(crate) fn report(preset: rules::RulePreset) -> game::PlayReport {
        use eval::{Evaluation, GaugeResult, Tally};
        use rules::PerJudgment;
        let tally = Tally {
            counts: PerJudgment {
                perfect: 3,
                great: 5,
                good: 7,
                bad: 11,
                poor: 13,
            },
            ex_score: 11,
            bp: 24,
            combo: 2,
            max_combo: 4,
            empty_poor: 6,
            ..Default::default()
        };
        let gauges = preset
            .gauges
            .iter()
            .map(|g| GaugeResult {
                start: g.start,
                value: GaugeValue(6_123_400),
                reference: GaugeValue(6_123_400),
                failed_at: None,
                cleared: false,
                history: Vec::new(),
            })
            .collect();
        game::PlayReport {
            assisted: false,
            attempt: 2,
            seeded: false,
            end: game::PlayEnd::Completed,
            tail_cut: None,
            tail_skipped: false,
            closing: None,
            reload_error: None,
            output_error: None,
            input_error: None,
            live: Vec::new(),
            tally,
            displayed_gauge: game::GaugeIndex(0),
            record: Some(record(&preset, replay::Incomplete::default())),
            saved: None,
            result: Some(game::ResultSummary {
                evaluation: Ok(Evaluation {
                    events: Vec::new(),
                    tally,
                    gauges,
                    completed: true,
                    final_deadline: TimeUs(1_200_000),
                }),
                matches_live: true,
                recommended_offset: None,
            }),
            best: None,
            preset,
        }
    }

    /// The result screen of `report` over the presets in `dir`.
    pub(crate) fn screen(dir: &Path, report: &game::PlayReport) -> ResultScreen {
        let shelf = game::Shelf::open(dir.join("presets"), "tapestry").unwrap();
        ResultScreen::new(report, &shelf, &chart(), game::RECORDING_MEMORY)
    }

    /// The end screen of `report`, viewed on `screen`.
    fn lines_of(report: &game::PlayReport, screen: &ResultScreen, autoplay: bool) -> Vec<String> {
        super::lines(
            report,
            screen,
            0,
            LoadTimes::default(),
            QUEUE,
            &hints(),
            &super::Kept {
                autoplay,
                ..super::Kept::default()
            },
        )
    }

    /// The best line sits under the view and names the preset the play was
    /// played with, also while another preset's what-if shows.
    #[test]
    fn the_best_line_names_the_played_preset_under_any_view() {
        let dir = tempfile::tempdir().unwrap();
        let mut played = report(rules::tapestry());
        played.best = Some(game::BestView::NotCounted(crate::bests::miss(
            library::Ineligible::EndedMidway,
        )));
        let mut s = screen(dir.path(), &played);
        let line = |s: &ResultScreen| lines_of(&played, s, false)[12].clone();
        assert_eq!(line(&s), "TAPESTRY BEST NOT UPDATED: ENDED MIDWAY");
        s.step(1, &played, &chart());
        let viewed = s.viewed().unwrap().name.clone();
        assert_ne!(viewed, "tapestry");
        assert!(lines_of(&played, &s, false)[2].contains(&viewed.to_uppercase()));
        assert_eq!(line(&s), "TAPESTRY BEST NOT UPDATED: ENDED MIDWAY");
    }

    /// The built-in result keeps every reason a best was not updated,
    /// those a skin's strip leaves out included (#886).
    #[test]
    fn the_built_in_result_shows_every_best_not_updated() {
        let dir = tempfile::tempdir().unwrap();
        let mut played = report(rules::tapestry());
        let s = screen(dir.path(), &played);
        for (view, _) in crate::result_present::tests::strip_best_cases() {
            let (game::BestView::Counted {
                ineligible: Some(miss),
                ..
            }
            | game::BestView::NotCounted(miss)) = &view
            else {
                panic!("{view:?}");
            };
            let want = format!("TAPESTRY BEST NOT UPDATED: {}", miss.why.to_uppercase());
            played.best = Some(view.clone());
            let line = lines_of(&played, &s, false)[12].clone();
            assert!(line.starts_with(&want), "{line:?}, {want:?}");
        }
    }

    /// The gauges are named by the preset viewed: as played, the preset the
    /// play used, whose renamed gauges are pinned as played.
    #[test]
    fn gauges_are_named_by_the_viewed_preset() {
        let dir = tempfile::tempdir().unwrap();
        let mut preset = rules::tapestry();
        let ids: Vec<String> = preset.gauges.iter().map(|g| g.id.clone()).collect();
        assert!(!ids.is_empty());
        for g in &mut preset.gauges {
            g.id = format!("{}-renamed", g.id);
        }
        let played = report(preset);
        let s = screen(dir.path(), &played);
        let lines = lines_of(&played, &s, false);
        assert_eq!(lines.len(), SUMMARY_LINES);
        assert!(lines.contains(&super::queue_line(QUEUE)), "{lines:?}");
        for id in &ids {
            let named = format!("{}-RENAMED 61.234% NOT CLEAR", id.to_uppercase());
            assert!(
                lines.iter().any(|l| l.contains(&named)),
                "{named} in {lines:?}"
            );
        }
        // Another preset's gauges are named by it.
        let mut what_if = summary(played.tally, false);
        for (i, g) in what_if.gauges.iter_mut().take(2).enumerate() {
            *g = Some(GaugeEnd {
                started_at_default: i == 1,
                cleared: true,
                ..gauge(i, 5_000_000)
            });
        }
        let lr2 = rules::lr2_style();
        let cells = super::gauge_cells(&what_if, Some(&lr2), 37);
        let rest = " 50.000% CLEAR (DEF)";
        assert_eq!(
            cells,
            [
                format!("{} 50.000% CLEAR", lr2.gauges[0].id.to_uppercase()),
                // Cut within its cell, keeping the value.
                format!("{}{rest}", super::fit(&lr2.gauges[1].id, 37 - rest.len())),
            ]
        );
    }

    /// A summary of `tally` listing no gauge, with empty graphs.
    fn summary(tally: eval::Tally, as_played: bool) -> ViewSummary {
        ViewSummary {
            tally,
            gauges: [None; SHOWN_GAUGES],
            more_gauges: 0,
            coverage: Coverage::Recorded,
            as_played,
            graphs: Arc::new(game::ResultGraphs::EMPTY),
            figures: game::ResultFigures {
                notes: 0,
                max_ex: 0,
                rate: None,
                next_rank: 0,
                clear: game::BestLamp::Failed,
                cleared: false,
                gauge_permille: 0,
                duration_us: None,
                timing: None,
                areas: [[0; 2]; 5],
            },
            best: None,
        }
    }

    /// The gauge at index `i`, at `value`, not cleared.
    fn gauge(i: usize, value: i64) -> GaugeEnd {
        GaugeEnd {
            gauge: u16::try_from(i).unwrap(),
            value: GaugeValue(value),
            cleared: false,
            failed_at: None,
            started_at_default: false,
        }
    }

    /// P2: a failed survival gauge's cell says when it failed; with the
    /// largest value, a default start and a long name, every part of the
    /// cell fits its width, the name cut to make room.
    #[test]
    fn failed_survival_cells_say_when_and_fit() {
        let mut s = summary(report(rules::tapestry()).tally, false);
        s.gauges[0] = Some(GaugeEnd {
            failed_at: Some(TimeUs(42_123_000)),
            ..gauge(1, 0)
        });
        s.gauges[1] = Some(GaugeEnd {
            failed_at: Some(TimeUs(3_599_987_654)),
            started_at_default: true,
            ..gauge(0, 100 * GaugeValue::PERCENT)
        });
        let mut preset = rules::tapestry();
        preset.gauges[0].id = "n".repeat(80);
        let cells = super::gauge_cells(&s, Some(&preset), super::CELL);
        assert_eq!(cells[0], "SURVIVAL 0.000% FAIL 42.1S");
        assert_eq!(cells[1].len(), super::CELL);
        assert!(
            cells[1].ends_with(".. 100.000% FAIL 3599.9S (DEF)"),
            "{}",
            cells[1]
        );
        assert!(cells[1].starts_with("NNN"), "{}", cells[1]);
    }

    /// P1: the early/late lines show the tally's FAST and SLOW as the
    /// totals, empty POORs in, then its early and late counts by judgment,
    /// and the speed when it is not 100 %; at the largest counts a chart
    /// can hold they fit the line.
    #[test]
    fn early_late_lines_show_the_counts_and_fit() {
        let per = |perfect, great, good, bad, poor| rules::PerJudgment {
            perfect,
            great,
            good,
            bad,
            poor,
        };
        let tally = |early, late, empty: (u32, u32)| eval::Tally {
            early,
            late,
            empty_poor_early: empty.0,
            empty_poor_late: empty.1,
            ..report(rules::tapestry()).tally
        };
        let t = game::Timing {
            exact: 4,
            ..game::Timing::NONE
        };
        let played = tally(per(310, 80, 30, 8, 2), per(298, 60, 25, 9, 1), (3, 1));
        assert_eq!(
            super::timing_lines(&played, &t, bms_model::Speed::NORMAL),
            [
                "EARLY 123  LATE 96  (NOT PERFECT)  ON TIME 4",
                "E/L PF 310/298 GR 80/60 GD 30/25 BD 8/9 PR 2/1",
            ]
        );
        let slow = bms_model::Speed::from_twentieths(15).unwrap();
        assert!(super::timing_lines(&played, &t, slow)[0].ends_with("  AT 75% SPEED"));
        // The loader's 500,000 objects: ten 5-digit counts, or one
        // 6-digit total with the rest small.
        let t = game::Timing {
            exact: 99_999,
            ..game::Timing::NONE
        };
        let five = per(49_999, 49_999, 49_999, 49_999, 49_999);
        let wide = tally(five, five, (0, 0));
        let tall = tally(per(0, 499_999, 0, 0, 0), per(0, 0, 0, 0, 0), (0, 0));
        for n in [wide, tall] {
            for line in super::timing_lines(&n, &t, bms_model::Speed::FASTEST) {
                assert!(line.len() <= COLUMNS, "{line}");
            }
        }
        assert!(
            super::timing_lines(&wide, &t, bms_model::Speed::NORMAL)[1]
                .starts_with("PF 49999/49999")
        );
    }

    /// The view line names the viewed preset, and a what-if's coverage
    /// gets its own line with the time in seconds to three decimals.
    #[test]
    fn what_if_labels_name_the_preset_and_the_time() {
        let mut s = summary(report(rules::tapestry()).tally, true);
        let label = |s: &ViewSummary| {
            (
                super::view_label(ViewStatus::Ready(s), "LR2-STYLE"),
                super::coverage_line(ViewStatus::Ready(s)),
            )
        };
        assert_eq!(label(&s), ("AS PLAYED".to_owned(), String::new()));
        s.as_played = false;
        assert_eq!(
            label(&s),
            ("WHAT-IF UNDER LR2-STYLE".to_owned(), String::new())
        );
        s.coverage = Coverage::NoInputAfter(TimeUs(60_180_000));
        assert_eq!(label(&s).1, "NO INPUT AFTER 60.180 S");
        s.coverage = Coverage::EndedMidway(TimeUs(1_649_999));
        assert_eq!(label(&s).1, "ENDED MIDWAY AT 1.649 S, NO CLEAR");
        assert_eq!(
            super::view_label(
                ViewStatus::OverBudget {
                    needed: 9,
                    budget: 1
                },
                "MINE"
            ),
            "TOO LARGE TO RE-EVALUATE UNDER MINE"
        );
        assert_eq!(
            super::view_label(ViewStatus::NothingRecorded, "MINE"),
            "NOTHING WAS RECORDED"
        );
    }

    /// Lines 2 to 8 of a screen whose viewed file broke after reloading,
    /// with the play's own reload error: the strip, the view, the
    /// coverage, the file's error, the two notices and the reload error;
    /// the coverage and the standing error each keep their own line after
    /// the notices roll over.
    #[test]
    fn the_view_lines_show_the_strip_notices_and_reload_error() {
        let dir = tempfile::tempdir().unwrap();
        let presets = dir.path().join("presets");
        std::fs::create_dir_all(&presets).unwrap();
        let mine = presets.join("mine.toml");
        let mut late = rules::tapestry();
        for t in [&mut late.tables.keys, &mut late.tables.scratch] {
            t.windows.bad.late = TimeUs(400_000);
        }
        std::fs::write(&mine, game::preset_to_toml(&late)).unwrap();
        let mut played = report(rules::tapestry());
        let rec = played.record.as_mut().unwrap();
        rec.status.end = replay::EndStatus::PlayedToEnd;
        rec.status.finalized = TimeUs(1_180_000);
        played.reload_error = Some(game::PresetFileError::io(
            presets.join("tapestry-old.toml"),
            std::io::ErrorKind::NotFound,
        ));
        let mut shelf = game::Shelf::open(presets.clone(), "tapestry").unwrap();
        let mut s = ResultScreen::new(&played, &shelf, &chart(), game::RECORDING_MEMORY);
        // tapestry, beatoraja-style, lr2-style, mine: back one.
        s.step(-1, &played, &chart());
        let broken = |text: &str| {
            std::fs::write(&mine, text).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&mine)
                .unwrap()
                .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
                .unwrap();
        };
        broken("windows = [");
        shelf.check();
        s.sync(&played, &shelf, &chart());
        // Two more files failing roll the viewed file's notice out.
        for other in ["zz.toml", "yy.toml"] {
            std::fs::write(presets.join(other), "windows = [").unwrap();
            shelf.check();
            s.sync(&played, &shelf, &chart());
        }
        let lines = lines_of(&played, &s, false);
        let error = "MINE.TOML: THE PRESET FILE CANNOT BE READ";
        let got: Vec<&str> = lines[1..8].iter().map(String::as_str).collect();
        assert_eq!(got[0], "< LR2-STYLE  >MINE!<  YY! >  4/6");
        assert_eq!(got[1], "WHAT-IF UNDER MINE");
        assert_eq!(got[2], "NO INPUT AFTER 1.180 S");
        assert!(
            got[3].starts_with(&format!("FILE DID NOT RELOAD: {error}")),
            "{got:?}"
        );
        assert!(got[4].starts_with("ZZ.TOML: "), "{got:?}");
        assert!(got[5].starts_with("YY.TOML: "), "{got:?}");
        assert_eq!(
            got[6],
            "THIS PLAY USED THE PREVIOUS TAPESTRY: TAPESTRY-OLD.TOML: ENTITY NOT FOUND"
        );
        // The viewed file's notice went; its standing error did not.
        assert!(
            s.notices()
                .all(|n| matches!(n, Notice::Failed(e) if e.path != mine)),
            "{:?}",
            s.notices().collect::<Vec<_>>()
        );
        assert_eq!(s.file_error().map(|e| &e.path), Some(&mine));
        assert!(lines.iter().all(|l| l.len() <= COLUMNS), "{lines:?}");
    }

    /// The console says the view again when its entry changes, even to one
    /// of the same name, and when its error changes.
    #[test]
    fn the_view_is_logged_by_entry_and_error() {
        let dir = tempfile::tempdir().unwrap();
        let presets = dir.path().join("presets");
        std::fs::create_dir_all(&presets).unwrap();
        let mine = presets.join("mine.toml");
        let write = |text: &str| {
            std::fs::write(&mine, text).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&mine)
                .unwrap()
                .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
                .unwrap();
        };
        // Played under `mine`, whose file changed since: `mine` as played is
        // pinned beside the file `mine`.
        let played_preset = rules::RulePreset {
            id: "mine".to_owned(),
            ..rules::tapestry()
        };
        let mut lr2 = rules::lr2_style();
        lr2.id = "mine".to_owned();
        write(&game::preset_to_toml(&lr2));
        let played = report(played_preset);
        let mut shelf = game::Shelf::open(presets.clone(), "mine").unwrap();
        let mut s = ResultScreen::new(&played, &shelf, &chart(), game::RECORDING_MEMORY);
        let pinned = super::view_log(&s).unwrap();
        assert!(matches!(pinned.0, game::EntryId::AsPlayed(_)));
        s.step(1, &played, &chart());
        let file = super::view_log(&s).unwrap();
        assert_eq!(file.0, game::EntryId::UserFile("mine".to_owned()));
        assert_ne!(pinned, file);
        write("windows = [");
        shelf.check();
        s.sync(&played, &shelf, &chart());
        let broken = super::view_log(&s).unwrap();
        assert_eq!(broken.0, file.0);
        assert_ne!(broken, file);
        assert!(broken.1.contains("mine.toml"), "{}", broken.1);
    }

    /// Long names and errors are cut to the line with a trailing `..`, a
    /// gauge's name within its cell, never the whole row.
    #[test]
    fn long_names_and_errors_are_cut_with_a_marker() {
        let long = "x".repeat(200);
        let cut = super::fit(&long, COLUMNS);
        assert_eq!(cut.len(), COLUMNS);
        assert!(cut.ends_with(".."));
        let mut preset = rules::tapestry();
        preset.gauges[0].id = "g".repeat(60);
        let mut s = summary(report(rules::tapestry()).tally, true);
        s.gauges[0] = Some(gauge(0, 5_000_000));
        s.gauges[1] = Some(GaugeEnd {
            cleared: true,
            ..gauge(1, 5_000_000)
        });
        let cells = super::gauge_cells(&s, Some(&preset), 37);
        assert_eq!(cells[0].len(), 37);
        assert!(cells[0].ends_with(".. 50.000% NOT CLEAR"), "{}", cells[0]);
        assert!(
            cells[1].starts_with("SURVIVAL 50.000% CLEAR"),
            "{}",
            cells[1]
        );
    }

    /// A seventh gauge or more shows as a count in place of the sixth; the
    /// list the summary holds, an emphasized gauge in the fifth slot
    /// included, is named in its order.
    #[test]
    fn gauges_past_six_show_a_count() {
        let mut s = summary(report(rules::tapestry()).tally, true);
        for (i, g) in s.gauges.iter_mut().take(5).enumerate() {
            *g = Some(gauge(if i == 4 { 7 } else { i }, 0));
        }
        s.more_gauges = 4;
        let cells = super::gauge_cells(&s, None, 37);
        assert_eq!(cells.len(), SHOWN_GAUGES);
        assert_eq!(cells[5], "+4 MORE");
        assert_eq!(cells[3], "GAUGE 4 0.000% NOT CLEAR");
        assert_eq!(cells[4], "GAUGE 8 0.000% NOT CLEAR");
    }

    /// The page carries the viewed summary's graphs, the very ones the
    /// result screen holds; a view it refused (too large) carries none; a
    /// settings change makes a page with new settings lines and the same
    /// graphs.
    #[test]
    fn the_page_carries_the_view_graphs_until_the_view_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let played = report(rules::tapestry());
        let shelf = game::Shelf::open(dir.path().join("presets"), "tapestry").unwrap();
        let mut s = ResultScreen::new(&played, &shelf, &chart(), 1);
        let ViewStatus::Ready(own) = s.status() else {
            panic!("{:?}", s.status());
        };
        let graphs = super::view_graphs(&s).unwrap();
        assert!(Arc::ptr_eq(&graphs, &own.graphs));
        assert!(graphs.traces[0].is_some());
        let base = super::EndPage {
            lines: vec!["A".to_owned()],
            graphs: Some(Arc::clone(&graphs)),
            #[cfg(feature = "dev-tools")]
            id: None,
        };
        let t = game::Tuning {
            system: game::Volume {
                percent: 100,
                intent: false,
            },
            key: game::Volume {
                percent: 100,
                intent: false,
            },
            background: game::Volume {
                percent: 100,
                intent: false,
            },
            display_offset_us: 0,
            input_offset_us: 0,
        };
        let speed = super::SpeedLine::default();
        let page = super::with_settings(&base, t, speed);
        let changed = super::with_settings(
            &base,
            game::Tuning {
                system: game::Volume {
                    percent: 100,
                    intent: false,
                },
                key: game::Volume {
                    percent: 35,
                    intent: false,
                },
                background: game::Volume {
                    percent: 35,
                    intent: false,
                },
                ..t
            },
            speed,
        );
        assert_ne!(page.lines, changed.lines);
        assert_eq!(changed.lines.len(), 3);
        assert!(Arc::ptr_eq(page.graphs.as_ref().unwrap(), &graphs));
        assert!(Arc::ptr_eq(changed.graphs.as_ref().unwrap(), &graphs));
        // The next entry is a what-if over the budget of 1 byte.
        s.step(1, &played, &chart());
        assert!(matches!(s.status(), ViewStatus::OverBudget { .. }));
        assert!(super::view_graphs(&s).is_none());
    }

    /// A refused file's stem that is not a name is drawn with `?` for
    /// what the bitmap font cannot draw, by its file name only.
    #[test]
    fn refused_stem_is_drawn_ascii_safe() {
        let e = game::PresetFileError::io(
            Path::new("C:/data/presets").join("曲の設定.toml"),
            std::io::ErrorKind::InvalidData,
        );
        let text = super::fit(&super::preset_error_text(&e), COLUMNS);
        assert_eq!(text, "????.TOML: INVALID DATA");
        let io = game::ShelfError::Io {
            path: Path::new("C:/data/presets").to_owned(),
            kind: std::io::ErrorKind::PermissionDenied,
        };
        assert_eq!(super::shelf_error_text(&io), "presets: permission denied");
        // A name is drawn; a value that is not a name, a path perhaps, never.
        let unknown = |v: &str| {
            super::shelf_error_text(&game::ShelfError::Unknown(game::UnknownPreset(
                v.to_owned(),
            )))
        };
        assert!(unknown("mine").contains("`mine`"), "{}", unknown("mine"));
        let path = unknown("C:/Users/me/presets/custom.toml");
        assert_eq!(
            path,
            "the chosen preset in player.toml is not a preset name"
        );
    }

    /// Whatever the summary holds, the key hints stay on their line and the
    /// settings lines, the input offset with its keys among them, follow
    /// within the 25 lines the screen draws, after an offset change too.
    #[test]
    fn the_key_hint_line_is_always_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut played = report(rules::tapestry());
        played.end = game::PlayEnd::Aborted(game::AbortCause::InputFailed);
        played.input_error = Some(game::InputWaitError::Gone);
        played.output_error = Some(audio::OutputError::DeviceLost);
        played.record = Some(record(
            &played.preset,
            replay::Incomplete {
                suspend: true,
                ..replay::Incomplete::default()
            },
        ));
        played.result.as_mut().unwrap().recommended_offset = Some(game::RecommendedOffset {
            median: TimeUs(1_000),
            spread: TimeUs(0),
            samples: 40,
        });
        let s = screen(dir.path(), &played);
        let mut page = lines_of(&played, &s, false);
        assert_eq!(
            page[SUMMARY_LINES - 1],
            "BACKSPACE: RETRY  ESCAPE: BACK  LEFT/RIGHT: PRESET"
        );
        page.extend(super::settings_lines(
            game::Tuning {
                system: game::Volume {
                    percent: 100,
                    intent: false,
                },
                key: game::Volume {
                    percent: 100,
                    intent: false,
                },
                background: game::Volume {
                    percent: 100,
                    intent: false,
                },
                display_offset_us: -12_000,
                input_offset_us: -7_500,
            },
            super::SpeedLine::default(),
        ));
        // The view's early/late lines under its counts, and its gauge
        // cells on the rows the renderer marks, the second cell at its
        // column.
        assert_eq!(page[10], "EARLY 0  LATE 0  (NOT PERFECT)  ON TIME 0");
        assert_eq!(page[11], "E/L PF 0/0 GR 0/0 GD 0/0 BD 0/0 PR 0/0");
        let cells = &page[render::RESULT_GAUGE_ROW];
        assert!(cells.starts_with("NORMAL 61.234% NOT CLEAR"), "{cells}");
        assert_eq!(
            cells.get(render::RESULT_CELL_COLUMN..),
            Some("SURVIVAL 61.234% NOT CLEAR")
        );
        assert_eq!(page.len(), 28);

        assert_eq!(
            page[27],
            "F5/F6 DISPLAY -12.0 MS  F7/F8 INPUT -7.5 MS (NEXT PLAY)  F9 OVERLAY"
        );
        assert!(page.iter().all(|l| l.len() <= COLUMNS), "{page:?}");
    }

    /// A play the input thread ended names the cause, the error and, for its
    /// record, the incomplete reason, alone or with others.
    #[test]
    fn an_input_failure_is_named_on_the_end_screen() {
        let dir = tempfile::tempdir().unwrap();
        let preset = rules::tapestry();
        let mut played = report(preset.clone());
        played.end = game::PlayEnd::Aborted(game::AbortCause::InputFailed);
        played.input_error = Some(game::InputWaitError::Gone);
        let lines =
            |played: &game::PlayReport| lines_of(played, &screen(dir.path(), played), false);
        let incomplete = |l: &[String]| {
            l.iter()
                .filter(|l| l.starts_with("RECORD INCOMPLETE"))
                .cloned()
                .collect::<Vec<_>>()
        };
        let shown = lines(&played);
        for line in [
            "RESULT: ENDED MIDWAY (INPUT FAILED)",
            "INPUT: THE INPUT THREAD IS GONE",
        ] {
            assert!(shown.iter().any(|l| l == line), "{line} in {shown:?}");
        }
        assert!(incomplete(&shown).is_empty(), "{shown:?}");
        let only = replay::Incomplete {
            input_failed: true,
            ..replay::Incomplete::default()
        };
        let both = replay::Incomplete {
            suspend: true,
            ..only
        };
        for (reasons, line) in [
            (only, "RECORD INCOMPLETE: INPUT FAILED"),
            (both, "RECORD INCOMPLETE: SUSPEND, INPUT FAILED"),
        ] {
            played.record = Some(record(&preset, reasons));
            assert_eq!(incomplete(&lines(&played)), [line]);
        }
        played.record = Some(record(&preset, replay::Incomplete::default()));
        assert!(incomplete(&lines(&played)).is_empty());
    }

    /// A record of an aborted play with no input, incomplete for `reasons`.
    fn record(preset: &rules::RulePreset, reasons: replay::Incomplete) -> replay::PlayRecord {
        replay::PlayRecord {
            assist: Default::default(),
            ln_mode: bms_model::LnMode::Ln,
            start_tuning: Some(replay::StartTuning::default()),
            versions: replay::Versions {
                evaluator: rules::Implementation::STANDARD_VERSION,
                app: "0.0.0-test".to_owned(),
                provenance: replay::BuildProvenance::Development,
            },
            chart: replay::ChartRecord::default(),
            preset: replay::PresetRecord::of(preset),
            session_policy: "default".to_owned(),
            devices: replay::DeviceRecord {
                sources: Vec::new(),
                audio_offset: bms_model::TimeUs(0),
                display_offset: bms_model::TimeUs(0),
                wake: replay::WakePolicy::Timer {
                    heartbeat_us: 1_000,
                },
            },
            play_type: replay::PlayType::Full,
            speed: bms_model::Speed::NORMAL,
            start: eval::InputStart {
                opened_at: bms_model::TimeUs(-1_000_000),
                held: Vec::new(),
            },
            events: Vec::new(),
            arrivals: Vec::new(),
            status: replay::Status {
                end: replay::EndStatus::EndedMidway,
                finalized: bms_model::TimeUs(0),
                incomplete: reasons,
            },
        }
    }

    /// P3: an autoplay play's end screen says it was not saved and shows
    /// the result, but neither recommendation line, even with a
    /// recommendation; the same report from a saved session shows both
    /// and no such line.
    #[test]
    fn autoplay_end_screen_says_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let mut played = report(rules::tapestry());
        played.result.as_mut().unwrap().recommended_offset = Some(game::RecommendedOffset {
            median: bms_model::TimeUs(0),
            spread: bms_model::TimeUs(0),
            samples: 40,
        });
        let s = screen(dir.path(), &played);
        let recommends = |l: &[String]| {
            l.iter()
                .filter(|l| {
                    l.contains("RECOMMENDED INPUT OFFSET") || l.contains("MEDIAN DEVIATION")
                })
                .count()
        };
        let auto = lines_of(&played, &s, true);
        assert!(auto.iter().any(|l| l == "AUTOPLAY: NOT SAVED"), "{auto:?}");
        assert!(auto.iter().any(|l| l.starts_with("PERFECT 3")), "{auto:?}");
        assert!(
            auto.iter()
                .any(|l| l == "RE-EVALUATION MATCHES THE LIVE PLAY")
        );
        assert_eq!(recommends(&auto), 0, "{auto:?}");
        let saved = lines_of(&played, &s, false);
        assert!(!saved.iter().any(|l| l.contains("AUTOPLAY")), "{saved:?}");
        assert_eq!(recommends(&saved), 2, "{saved:?}");
    }

    #[test]
    fn the_result_shows_its_replay_slots_and_a_playback_is_not_saved() {
        use game::SlotState::{Empty, Held, Saved};
        let dir = tempfile::tempdir().unwrap();
        let mut played = report(rules::tapestry());
        played.result.as_mut().unwrap().recommended_offset = Some(game::RecommendedOffset {
            median: TimeUs(0),
            spread: TimeUs(0),
            samples: 40,
        });
        let s = screen(dir.path(), &played);
        let with = |slots: &super::Kept| {
            super::lines(&played, &s, 0, LoadTimes::default(), QUEUE, &hints(), slots)
        };
        let mut slots = super::Kept {
            autoplay: false,
            states: [Held, Empty, Saved, Empty],
            savable: true,
            playback: false,
            notice: None,
        };
        let page = with(&slots);
        assert_eq!(
            page[SUMMARY_LINES - 2],
            "REPLAY SLOTS 1 HELD  2 -  3 SAVED  4 -  1-4: SAVE"
        );
        assert!(
            page.iter()
                .any(|l| l.starts_with("RECOMMENDED INPUT OFFSET"))
        );
        slots.savable = false;
        assert_eq!(
            with(&slots)[SUMMARY_LINES - 2],
            "REPLAY SLOTS 1 HELD  2 -  3 SAVED  4 -"
        );
        slots.notice = Some("SLOT 2 NOT SAVED: not a regular file".to_owned());
        assert_eq!(
            with(&slots)[SUMMARY_LINES - 2],
            "SLOT 2 NOT SAVED: NOT A REGULAR FILE"
        );
        let playback = with(&super::Kept {
            playback: true,
            ..super::Kept::default()
        });
        assert!(
            playback.iter().any(|l| l == "REPLAY: NOT SAVED"),
            "{playback:?}"
        );
        assert!(
            !playback
                .iter()
                .any(|l| l.contains("RECOMMENDED INPUT OFFSET")),
            "{playback:?}"
        );
    }
}
