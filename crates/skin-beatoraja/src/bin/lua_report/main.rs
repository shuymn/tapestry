//! The Lua conversion report (docs/stage3.md §3, the conversion report),
//! for the developer's PC:
//! `lua_report [--autoplay on|off] [--bga on|autoplay|off]
//! [--class veryhard|hard|normal|easy|veryeasy|none] [--level <n>|pending]
//! [--total <n>] [--notes <n>] [--result dense] [--option <name> <item>]...
//! [--file <name> <candidate>]... [--local] <root> <entry> [<root> <entry>]...`
//! imports each Lua skin (or JSON skin, an `entry` ending in `.json`,
//! which reports its outcome, kind, notes and frames alone), `entry`
//! relative to its skin folder `root`,
//! with its default configuration, but for what `--option` and `--file`
//! name and the BGA setting `--bga` gives (`on` by default; `autoplay`
//! reads `--autoplay`, off when not given), on the scene of the kind its header names, against import facts
//! with autoplay, the chart's judgment class and its play level as given
//! (`none` for a chart in no class, `pending` for a level the base
//! snapshot has pending; each
//! unavailable when not given), the chart's gauge total and its note
//! count as `--total` and `--notes` give them (read by a play text's
//! value only; unavailable when not given, so the text keeps its read) and, with `--result dense`, a result
//! scene's view known: a ready result with a known best, its chart of
//! the judgment class given, dense timelines (512 bins of 2 s, every
//! channel 9 and 19 notes unjudged), a gauge
//! history crossing its border in every column and a deviation in every
//! ms slot, over which a result skin that imports is then drawn (its
//! widget charge, quad capacity, the most quads a frame drew, the quads
//! dropped and the chip quads), as a decision skin that imports is drawn
//! over its declared scene and fade-out with placeholder labels; and
//! prints its kind, what did not convert
//! as allowlisted counts and outcomes, how many script and unread-entry
//! roots its configured table holds, a record per callback consumer
//! (where it is defined, its field, role, disposition and reason, why a
//! callback classified but never consumed was left, and each inert
//! function the source never reads), a selection or result runtime's one
//! frame over a zero state (whether its notes are complete, its stops,
//! and each note: the id it does not answer with what it gave, or the
//! callback whose call failed, located), and the import facts it read and
//! recorded, each skin by its index in the arguments and each file by its
//! index among those it consulted, then the skins per kind (`none` for a
//! header refused). It prints no source, name, path, string or Lua error,
//! except under `--local`: each runtime note is then followed by its file,
//! and each record by a `local` line with its file, the destination it was
//! consumed for (its index, the kind its `id` names and that `id`) and,
//! when it lowered, whether its generated expression is a constant, that
//! expression and its guards, and the report adds the configuration as
//! resolved and a `destination` line per destination with what the import
//! made of it and its notes. That output stays on the developer's PC.
//! Each imported gauge widget is listed with its segments and motion.
//!
//! `lua_report --catalogue <root> <entry> [<root> <entry>]...` prints, per
//! skin, its header as the importer parses it, one tab-separated line per
//! named option item (`option`, the option, the item) and per named file
//! choice candidate (`file`, the choice, the candidate), its names'
//! backslashes, tabs, CRs and LFs escaped: the rows the walk toggles, in
//! its order (configuration n is a skin's n-th row). A JSON skin's header
//! is read as the JSON import reads it. It names the skin's own options,
//! so it too stays on the developer's PC.
//!
//! `lua_report --walk <records> <root> <entry> [<root> <entry>]...` walks
//! each skin's default configuration and each catalogue row toggled alone
//! under `--autoplay off --class normal --level 12` (and `--result dense`
//! for a result skin), a refusal attempted once more, writes one
//! record per skin and configuration to `<records>` and prints, per skin,
//! the configurations walked and how many imported ([`walk`]).
//!
//! `lua_report --compare <kept> <new>` compares two walks' records and
//! exits 1 on a new failure, 2 when a skin must be re-baselined or a
//! configuration could not be judged, else 0 ([`compare`]). Neither mode
//! prints a skin's names, paths or strings, nor its file arguments.

mod compare;
mod label;
mod record;
mod walk;
#[cfg(test)]
mod walk_tests;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use bms_model::TimeUs;
use skin_beatoraja::lua::facts::{Fact, ImportFacts, JudgeClass};
use skin_beatoraja::lua::survey::{
    Choice, DestinationEntry, Local, RuntimeNoteRecord, Survey, probe, survey_json, survey_with,
};
use skin_beatoraja::{BgaMode, Cancel};
use skin_model::{
    BestFigures, BestRate, BestView, DEVIATION_SLOTS, GRAPH_COLUMNS, GaugeColumn, GaugeHistory,
    GaugeLook, LampKey, ResultChart, ResultFields, ResultNumber, ResultScore, ResultStatus,
    ResultView, ScreenKind, Timelines, TimingStats,
};

const USAGE: &str = "usage: lua_report [--autoplay on|off] [--bga on|autoplay|off] \
                     [--class veryhard|hard|normal|easy|veryeasy|none] \
                     [--level <n>|pending] [--total <n>] [--notes <n>] [--result dense] \
                     [--option <name> <item>]... \
                     [--file <name> <candidate>]... [--local] <root> <entry> [<root> <entry>]...\n\
                     \x20      lua_report --catalogue <root> <entry> [<root> <entry>]...\n\
                     \x20      lua_report --walk <records> <root> <entry> [<root> <entry>]...\n\
                     \x20      lua_report --compare <kept records> <new records>";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

/// The snapshot the flags at the front of `args` give, its scene each
/// skin's own, the configuration they name, whether `--local` asks for the
/// developer-local detail, and the arguments after them; `None` for a flag
/// it does not read.
fn facts(mut args: &[String]) -> Option<(ImportFacts, Choice, bool, &[String])> {
    let mut facts = ImportFacts::unavailable(ScreenKind::Play);
    let mut choice = Choice::default();
    let mut local = false;
    loop {
        match args {
            [flag, name, item, rest @ ..] if flag == "--option" => {
                choice.options.push((name.clone(), item.clone()));
                args = rest;
            }
            [flag, name, candidate, rest @ ..] if flag == "--file" => {
                choice.files.push((name.clone(), candidate.clone()));
                args = rest;
            }
            [flag, rest @ ..] if flag == "--local" => {
                local = true;
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--result" => {
                if v != "dense" {
                    return None;
                }
                let view = dense_view();
                facts.result = Fact::Known(ResultFields::of(&view));
                facts.result_inputs = Fact::Known(());
                choice.result = Some(view);
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--autoplay" => {
                let on = match v.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return None,
                };
                facts.autoplay = Fact::Known(on);
                choice.bga.autoplay = on;
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--bga" => {
                choice.bga.mode = match v.as_str() {
                    "on" => BgaMode::On,
                    "autoplay" => BgaMode::Autoplay,
                    "off" => BgaMode::Off,
                    _ => return None,
                };
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--level" => {
                facts.play_level = match v.as_str() {
                    "pending" => Fact::Pending,
                    n => Fact::Known(n.parse().ok()?),
                };
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--total" => {
                facts.total = Fact::Known(v.parse().ok()?);
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--notes" => {
                facts.chart_notes = Fact::Known(v.parse().ok()?);
                args = rest;
            }
            [flag, c, rest @ ..] if flag == "--class" => {
                facts.judge_class = Fact::Known(match c.as_str() {
                    "none" => None,
                    "veryhard" => Some(JudgeClass::VeryHard),
                    "hard" => Some(JudgeClass::Hard),
                    "normal" => Some(JudgeClass::Normal),
                    "easy" => Some(JudgeClass::Easy),
                    "veryeasy" => Some(JudgeClass::VeryEasy),
                    _ => return None,
                });
                args = rest;
            }
            [flag, ..] if flag.starts_with("--") => return None,
            _ => {
                // A dense view shows the class `--class` gives, whatever
                // the flags' order, as the attempt's chart carries it.
                if let (Some(view), Fact::Known(class)) = (&mut choice.result, facts.judge_class) {
                    view.chart.judge_class = class.map(JudgeClass::index);
                    facts.result = Fact::Known(ResultFields::of(view));
                }
                return Some((facts, choice, local, args));
            }
        }
    }
}

/// The view `--result dense` gives: a ready result with every best value
/// known, timing statistics, dense timelines (512 bins of 2 s, each
/// channel 9 and 100 notes a bin, 19 of them unjudged), a gauge history
/// whose every column crosses the border (an even column rising from 70 %
/// to 90 %, an odd one falling back), and a deviation in every ms slot
/// (up to 250) over 7-key judge areas.
fn dense_view() -> ResultView {
    let pct = |p: i64| rules::GaugeValue(p * rules::GaugeValue::PERCENT);
    let column = |i: usize| {
        let (low, high) = (pct(70), pct(90));
        let last = if i.is_multiple_of(2) { high } else { low };
        GaugeColumn { low, high, last }
    };
    let gauge = GaugeHistory {
        columns: std::array::from_fn(column),
        max: pct(100),
        border: pct(80),
        look: GaugeLook::Normal,
        reached: u16::try_from(GRAPH_COLUMNS).unwrap_or(u16::MAX),
        no_input_from: Some(200),
    };
    let deviations: [u32; DEVIATION_SLOTS] =
        std::array::from_fn(|i| 1 + u32::try_from(i % 250).unwrap_or(0));
    let bins = vec![[9; skin_model::TIMELINE_CHANNELS]; skin_model::MAX_TIMELINE_BINS];
    let notes = vec![100; skin_model::MAX_TIMELINE_BINS];
    ResultView {
        status: ResultStatus::Ready,
        chart: ResultChart::default(),
        score: ResultScore {
            clear: LampKey::Normal,
            cleared: true,
            ..ResultScore::default()
        },
        best: BestView::Known(BestFigures {
            ex: 900,
            ex_diff: 100,
            bp: ResultNumber::Shown(23),
            bp_diff: ResultNumber::Shown(-3),
            clear: LampKey::Hard,
            max_combo: ResultNumber::Shown(150),
            max_combo_diff: ResultNumber::Shown(-20),
            ex_updated: true,
            bp_updated: true,
            rate: Some(BestRate {
                rate_bp: 7_500,
                grade: 5,
                updated: true,
            }),
        }),
        timing: Some(TimingStats {
            samples: 500,
            mean_x100: -149,
            sd_x100: 1_234,
        }),
        timelines: Timelines::new(TimeUs(2_000_000), bins, notes, None).ok(),
        gauge: Some(Box::new(gauge)),
        deviations: Some(Box::new(deviations)),
        timing_areas: Some([[-20, 20], [-60, 60], [-160, 160], [-220, 220], [-500, 150]]),
        totals: Default::default(),
    }
}

/// A record's `local` line: its file, the destination it was consumed
/// for, and what it lowered to.
fn local_line(l: &Local) -> String {
    let mut s = format!("    local file {:?}", l.file);
    match &l.element {
        Some(e) => {
            let kind = e.kind.as_deref().unwrap_or("?");
            let _ = write!(s, " element {} {kind}", e.index);
            if let Some(id) = &e.id {
                let _ = write!(s, " id {id:?}");
            }
        }
        None => s.push_str(" element -"),
    }
    if let Some(l) = &l.lowered {
        let constant = if l.constant { "constant" } else { "expression" };
        let _ = write!(s, " lowered {constant} {:?}", l.src);
        if !l.guards.is_empty() {
            let _ = write!(s, " guards {:?}", l.guards.join(" && "));
        }
    }
    s
}

/// A destination's `destination` line and its `note` lines.
fn destination_lines(e: &DestinationEntry) -> String {
    let id =
        e.id.as_deref()
            .map_or_else(|| "-".to_owned(), |i| format!("{i:?}"));
    let kind = e.kind.as_deref().unwrap_or("-");
    let mut s = format!("  destination {} {id} {kind} {:?}", e.index, e.became);
    if !e.elements.is_empty() {
        let _ = write!(s, " elements {}..{}", e.elements.start, e.elements.end);
    }
    if e.suppressed > 0 {
        let _ = write!(s, " suppressed {}", e.suppressed);
    }
    s.push('\n');
    for n in &e.notes {
        let _ = write!(s, "    note {:?} {}", n.severity, n.kind);
        if let Some((file, line, col)) = &n.at {
            let _ = write!(s, " file {file:?} line {line} column {col}");
        }
        s.push('\n');
    }
    s
}

/// Whether a runtime book's list holds every note it was given: complete,
/// or incomplete with the occurrences counted past the cap.
fn completeness(dropped: u64) -> String {
    if dropped == 0 {
        "complete".to_owned()
    } else {
        format!(
            "incomplete ({dropped} occurrences past the cap of {})",
            skin_beatoraja::limits::MAX_NOTES
        )
    }
}

/// A runtime note's line: what it is and where, by module index.
fn runtime_note(n: &RuntimeNoteRecord) -> String {
    let what = label::runtime_what(n);
    let what = match (n.id, &n.gave) {
        (Some(id), Some(gave)) => format!("{what} {id} unanswered (gave {gave})"),
        _ => what.to_string(),
    };
    let at = n.at.map_or_else(
        || "?".to_owned(),
        |(module, line, col)| {
            let module = module.map_or_else(|| "?".to_owned(), |m| m.to_string());
            format!("module {module}, line {line}, column {col}")
        },
    );
    format!("{what} at {at}")
}

/// Skin `index`'s report, its `local` lines included when they are there.
fn report(index: usize, survey: &Survey) -> String {
    let mut s = String::new();
    let mut line = |l: &str| {
        s.push_str(l);
        s.push('\n');
    };
    line(&format!("skin {index}: {}", label::outcome(survey)));
    line(&format!("  kind: {}", label::kind(survey.kind)));
    if let Some((module, line_no, col)) = survey.at {
        line(&format!(
            "  at: module {module}, line {line_no}, column {col}"
        ));
    }
    line(&format!("  modules: {}", survey.modules));
    for a in &survey.atlas {
        line(&format!("  atlas: {}", label::atlas(a)));
    }
    if let Some((ops, callbacks)) = survey.frame_ops {
        line(&format!(
            "  frame: operations {ops} of {}, program callbacks {callbacks}",
            skin_model::MAX_SKIN_OPS
        ));
    }
    if let Some(e) = survey.play_ending {
        line(&format!(
            "  ending: finishmargin {} ms, fadeout {} ms",
            e.finish_margin.0 / 1_000,
            e.fadeout.0 / 1_000
        ));
    }
    if let Some((n, by)) = &survey.play_elements {
        let timers: Vec<String> = label::timers(by)
            .iter()
            .map(|(t, c)| format!("{t} {c}"))
            .collect();
        line(&format!("  elements: {n} (timers: {})", timers.join(", ")));
    }
    for (segments, motion) in &survey.gauges {
        line(&format!("  gauge {}", label::gauge(*segments, motion)));
    }
    let u = survey.usage;
    line(&format!(
        "  usage: instructions {} host calls {} native work {} loads {} (require {}, dofile {} (absent {})) \
         input bytes {} protected calls {} metatables {} peak memory {} \
         ast nodes {} captures {} expanded {}",
        u.instructions,
        u.host_calls,
        u.native_work,
        u.loads,
        u.requires,
        u.dofiles,
        u.missing_loads,
        u.input_bytes,
        u.protected_calls,
        u.metatables,
        u.peak_memory,
        u.ast_nodes,
        u.captures,
        u.expanded
    ));
    for (callable, n) in label::callables(survey) {
        line(&format!("  callable {callable}: {n}"));
    }
    line(&format!("  root script: {}", survey.root_script));
    line(&format!("  root unread: {}", survey.root_unread));
    if !survey.effects.is_empty() {
        let at = survey
            .effects_at
            .map_or_else(String::new, |(module, line, col)| {
                format!(" at module {module}, line {line}, column {col}")
            });
        line(&format!("  effects: {}{at}", label::effects(survey)));
    }
    for (outcome, n) in label::callbacks(survey) {
        line(&format!("  callback {outcome}: {n}"));
    }
    if let Some(rt) = &survey.runtime {
        let status: Vec<String> = label::status(rt)
            .iter()
            .map(|(s, n)| format!("{s} {n}"))
            .collect();
        line(&format!(
            "  runtime frame (fields 0): outputs {} status {} notes {} (+{}) \
             instructions {} host calls {} time {} us{}",
            rt.outputs,
            status.join(", "),
            rt.notes.len(),
            rt.dropped,
            rt.instructions,
            rt.host_calls,
            rt.micros,
            label::stopped(rt).map_or_else(String::new, |s| format!(" stopped {s}"))
        ));
        line(&format!(
            "  runtime notes: {}, stopped {}",
            completeness(rt.dropped),
            if rt.stops.is_empty() {
                "none".to_owned()
            } else {
                label::stops(rt)
                    .iter()
                    .map(label::Label::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ));
        for n in &rt.notes {
            line(&format!("  runtime note: {}", runtime_note(n)));
            if let Some(file) = &n.local {
                line(&format!("    local file {file:?}"));
            }
        }
    }
    for c in &survey.consumers {
        let at = c.at.map_or_else(
            || "module ?".to_owned(),
            |(module, line, _)| format!("module {module}, line {line}"),
        );
        let reason = c
            .reason
            .as_deref()
            .map_or_else(String::new, |r| format!(" ({r})"));
        line(&format!(
            "  consumer {at}: {} {} {}{reason}",
            c.field, c.role, c.disposition
        ));
        if let Some(l) = &c.local {
            line(&local_line(l));
        }
    }
    for (kind, n) in label::notes(survey) {
        line(&format!("  note {kind}: {n}"));
    }
    if let Some(r) = &survey.resolved {
        for (name, item, op) in &r.options {
            line(&format!("  resolved option {name:?} {item:?} {op:?}"));
        }
        for (name, candidate) in &r.files {
            line(&format!("  resolved file {name:?} {candidate:?}"));
        }
    }
    for e in &survey.destinations {
        for l in destination_lines(e).lines() {
            line(l);
        }
    }
    if let Some(f) = &survey.frames {
        line(&format!(
            "  frames: widget charge {} capacity {} most quads {} dropped {} chips {}",
            f.widget_quads, f.capacity, f.most, f.dropped, f.chips
        ));
    }
    for (fact, n) in label::facts(survey) {
        line(&format!("  fact {fact}: {n}"));
    }
    for r in &survey.reads {
        line(&format!("  recorded {}", label::read(r)));
    }
    s
}

/// The survey of `entry` in `root`: a JSON skin (an entry ending in
/// `.json`) takes the JSON import, every other entry the Lua one.
fn survey_entry(
    root: &str,
    entry: &str,
    facts: &ImportFacts,
    cancel: &Cancel,
    local: bool,
    choice: &Choice,
    budget: skin_beatoraja::lua::runtime::FrameBudget,
) -> Survey {
    if entry.ends_with(".json") {
        survey_json(&PathBuf::from(root), entry, choice)
    } else {
        survey_with(
            &PathBuf::from(root),
            entry,
            facts,
            cancel,
            local,
            choice,
            budget,
        )
    }
}

/// `s` with its backslashes, tabs, CRs and LFs escaped, so that it stays
/// one field of a tab-separated row.
fn escaped(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out
}

/// The header catalogue of each `<root> <entry>` pair in `args`, as
/// `--catalogue` prints it: the walk's rows ([`walk::rows`]) by name; a
/// header refused prints its refusal's label.
fn catalogue(args: &[String]) -> String {
    let mut s = String::new();
    for pair in args.chunks(2) {
        let [root, entry] = pair else { continue };
        let _ = writeln!(s, "skin\t{}\t{}", escaped(root), escaped(entry));
        let p = probe(&PathBuf::from(root), entry, &Cancel::new());
        let Some(header) = p.header() else {
            let refused = p.refused().map(|r| r.outcome).unwrap_or_default();
            let _ = writeln!(s, "refused\t{refused}");
            continue;
        };
        for row in walk::rows(header) {
            let (kind, name, value) = match row {
                walk::Row::Option { option, item } => {
                    let o = &header.options[option];
                    ("option", &o.name, &o.items[item].name)
                }
                walk::Row::File { file, candidate } => {
                    let f = &header.files[file];
                    ("file", &f.name, &Some(f.candidates[candidate].clone()))
                }
            };
            let (Some(name), Some(value)) = (name, value) else {
                continue;
            };
            let _ = writeln!(s, "{kind}\t{}\t{}", escaped(name), escaped(value));
        }
    }
    s
}

/// The panic hook of `--walk` and `--compare`: `panic` alone to `out`,
/// neither the message nor the location (a skin's text may be in either).
fn quiet_panics(out: impl std::io::Write + Send + Sync + 'static) {
    let out = std::sync::Mutex::new(out);
    std::panic::set_hook(Box::new(move |_| {
        if let Ok(mut o) = out.lock() {
            let _ = writeln!(o, "panic");
        }
    }));
}

/// What a mode printed and its exit code.
struct Done {
    code: i32,
    out: String,
    err: String,
}

impl Done {
    fn fail(err: String) -> Self {
        Self {
            code: 2,
            out: String::new(),
            err: err
                + "
",
        }
    }
}

/// `--walk <records> <root> <entry>...` over `src`.
fn walk_mode(records: &str, src: &mut dyn walk::Source, skins: &[walk::Skin], build: &str) -> Done {
    let (walked, summary) = walk::walk(src, skins, build);
    let text = match walked.to_text() {
        Ok(t) => t,
        // The serializer failed: nothing is written, and no summary given.
        Err(e) => return Done::fail(e),
    };
    if let Err(e) = std::fs::write(records, text) {
        return Done {
            out: summary,
            ..Done::fail(format!(
                "the records file could not be written: {:?}",
                e.kind()
            ))
        };
    }
    Done {
        code: 0,
        out: summary,
        err: String::new(),
    }
}

/// `--compare <kept> <new>`.
fn compare_mode(kept: &str, new: &str) -> Done {
    let read = |path: &str, name: &str| {
        std::fs::read_to_string(path)
            .map_err(|e| format!("{name}: could not be read: {:?}", e.kind()))
            .and_then(|text| record::Records::read(name, &text))
    };
    let runs = read(kept, "kept").and_then(|k| read(new, "new").map(|n| (k, n)));
    match runs.and_then(|(k, n)| compare::compare(&k, &n)) {
        Ok(v) => Done {
            code: v.code(),
            out: v.text,
            err: String::new(),
        },
        Err(e) => Done::fail(e),
    }
}

/// The walk's and the comparison's command lines; `None` for a usage
/// error.
fn new_mode(flag: &str, args: &[String]) -> Option<Done> {
    match (flag, args) {
        ("--walk", [records, pairs @ ..]) => {
            if records.starts_with("--")
                || pairs.is_empty()
                || !pairs.len().is_multiple_of(2)
                || pairs.iter().any(|a| a.starts_with("--"))
            {
                return None;
            }
            let skins: Vec<(String, String)> = pairs
                .chunks(2)
                .filter_map(|p| match p {
                    [r, e] => Some((r.clone(), e.clone())),
                    _ => None,
                })
                .collect();
            let named: Vec<walk::Skin> = skins.iter().map(|(r, e)| walk::Skin::at(r, e)).collect();
            Some(match build_identity() {
                Ok(build) => walk_mode(records, &mut walk::Disk(skins), &named, &build),
                Err(e) => Done::fail(e),
            })
        }
        ("--compare", [kept, new]) if !kept.starts_with("--") && !new.starts_with("--") => {
            Some(compare_mode(kept, new))
        }
        _ => None,
    }
}

/// The running build's identity: the SHA-256 of its executable.
fn build_identity() -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let bytes = std::env::current_exe()
        .and_then(std::fs::read)
        .map_err(|e| format!("the build's executable could not be read: {:?}", e.kind()))?;
    Ok(walk::hex(&Sha256::digest(&bytes)))
}

/// The command line's arguments; `None` when one is not valid Unicode
/// (never printed: it may name a skin).
fn arguments() -> Option<Vec<String>> {
    std::env::args_os()
        .skip(1)
        .map(std::ffi::OsString::into_string)
        .collect::<Result<_, _>>()
        .ok()
}

fn main() {
    let Some(all) = arguments() else {
        eprintln!("an argument is not valid Unicode");
        std::process::exit(2);
    };
    if let Some((flag, args)) = all.split_first() {
        match flag.as_str() {
            "--catalogue" => {
                if args.is_empty() || !args.len().is_multiple_of(2) {
                    usage();
                }
                print!("{}", catalogue(args));
                return;
            }
            "--walk" | "--compare" => {
                quiet_panics(std::io::stderr());
                let Some(done) = new_mode(flag, args) else {
                    usage()
                };
                print!("{}", done.out);
                eprint!("{}", done.err);
                std::process::exit(done.code);
            }
            _ => {}
        }
    }
    let Some((facts, choice, local, args)) = facts(&all) else {
        usage()
    };
    if args.is_empty() || !args.len().is_multiple_of(2) {
        usage();
    }
    let mut kinds: BTreeMap<label::Label, u32> = BTreeMap::new();
    for (index, pair) in args.chunks(2).enumerate() {
        let [root, entry] = pair else { continue };
        let cancel = Cancel::new();
        let survey = survey_entry(
            root,
            entry,
            &facts,
            &cancel,
            local,
            &choice,
            skin_beatoraja::lua::runtime::FrameBudget::Wall(
                skin_beatoraja::lua::limits::RUNTIME_FRAME_TIME,
            ),
        );
        print!("{}", report(index, &survey));
        *kinds.entry(label::kind(survey.kind)).or_default() += 1;
    }
    for (kind, n) in &kinds {
        println!("kind {kind}: {n}");
    }
}

#[cfg(test)]
mod tests {
    use skin_beatoraja::lua::facts::{Fact, JudgeClass};
    use skin_beatoraja::lua::survey::{
        Became, Choice, Consumer, DestinationEntry, DestinationNote, Element, Local, Lowered,
        Resolved, Survey, survey_json,
    };
    use skin_beatoraja::{NoteKind, PropertyKind, Severity};

    use skin_beatoraja::Cancel;
    use skin_beatoraja::lua::facts::ImportFacts;
    use skin_beatoraja::lua::survey::survey_with;
    use skin_model::ScreenKind;

    use super::{facts, report};

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_flags_set_the_snapshot_and_leave_the_skins() {
        let a = args("--autoplay off --class easy --level 12 root s.luaskin");
        let (f, _, local, rest) = facts(&a).unwrap();
        assert_eq!(f.autoplay, Fact::Known(false));
        assert_eq!(f.judge_class, Fact::Known(Some(JudgeClass::Easy)));
        assert_eq!(f.play_level, Fact::Known(12));
        assert!(!local);
        assert_eq!(rest, ["root", "s.luaskin"]);
        let a = args("--level pending root s.luaskin");
        let (f, ..) = facts(&a).unwrap();
        assert_eq!(f.play_level, Fact::Pending);
        assert_eq!(f.judge_class, Fact::Unavailable);
        let a = args("--class none root s");
        assert_eq!(facts(&a).unwrap().0.judge_class, Fact::Known(None));
        let a = args("root s.luaskin");
        let f = facts(&a).unwrap().0;
        assert_eq!(f.play_level, Fact::Unavailable);
        assert_eq!(
            (f.total, f.chart_notes),
            (Fact::Unavailable, Fact::Unavailable)
        );
        let a = args("--total 2147483647 --notes 1000 root s");
        let f = facts(&a).unwrap().0;
        assert_eq!(
            (f.total, f.chart_notes),
            (Fact::Known(i32::MAX), Fact::Known(1_000))
        );
    }

    /// A result skin's callback no expression represents is reported as
    /// the runtime's, and one runtime frame over a zero state is printed.
    #[test]
    fn a_runtime_callback_is_reported_and_run_once() {
        let a = args("root s.luaskin");
        let (f, choice, _, _) = facts(&a).unwrap();
        let d = tempfile::tempdir().unwrap();
        image::RgbaImage::from_pixel(64, 64, image::Rgba([255; 4]))
            .save(d.path().join("a.png"))
            .unwrap();
        std::fs::write(
            d.path().join("s.luaskin"),
            "local skin = { type = 7, name = \"t\", w = 1920, h = 1080 }\n\
             if not skin_config then return skin end\n\
             local ms = require(\"main_state\")\n\
             skin.source = { { id = \"a\", path = \"a.png\" } }\n\
             skin.image = { { id = \"dot\", src = \"a\", x = 0, y = 0, w = 8, h = 8 } }\n\
             skin.value = { { id = \"ex\", src = \"a\", x = 0, y = 0, w = 40, h = 8, divx = 10, \
                 digit = 4, ref = 71 },\n\
               { id = \"r\", src = \"a\", x = 0, y = 0, w = 40, h = 8, divx = 10, digit = 4, \
                 value = function() return ms.number(71) / 2 end } }\n\
             skin.destination = {\n\
               { id = \"ex\", dst = { { x = 0, y = 100, w = 4, h = 8 } } },\n\
               { id = \"r\", dst = { { x = 0, y = 120, w = 4, h = 8 } } },\n\
               { id = \"dot\", op = { 90 }, dst = { { x = 0, y = 300, w = 8, h = 8 } } } }\n\
             return skin\n",
        )
        .unwrap();
        let f = ImportFacts {
            scene: ScreenKind::Result,
            ..f
        };
        let s = survey_with(
            d.path(),
            "s.luaskin",
            &f,
            &Cancel::new(),
            false,
            &choice,
            skin_beatoraja::lua::runtime::FrameBudget::Unlimited,
        );
        assert_eq!(s.outcome, "imported");
        assert_eq!(s.outcomes.get("runtime"), Some(&1), "{:?}", s.outcomes);
        let rt = s.runtime.as_ref().unwrap();
        assert_eq!(rt.outputs, 1);
        assert_eq!(rt.status.get("ok"), Some(&1));
        assert!(rt.host_calls >= 1);
        let printed = report(0, &s);
        assert!(
            printed.contains("  runtime frame (fields 0): outputs 1 status ok 1 "),
            "{printed}"
        );
    }

    /// The result skin the runtime-note tests import, entry
    /// `result.luaskin` and module `parts.lua`: its EX score and its clear
    /// status's image (the profile's essentials), and four runtime
    /// callbacks in this order: a number's value reading number 300 on its
    /// first call (78 after), a draw in `parts.lua` reading text 9001 and
    /// raising, a draw reading option 901, and a draw in `parts.lua`
    /// calling an import-only capability.
    const NOTES_ENTRY: &str = "local skin = { type = 7, name = \"t\", w = 1920, h = 1080 }
if not skin_config then return skin end
local ms = require(\"main_state\")
local parts = require(\"parts\")
local n = 0
skin.source = { { id = \"a\", path = \"a.png\" } }
skin.image = { { id = \"dot\", src = \"a\", x = 0, y = 0, w = 8, h = 8 } }
skin.value = {
  { id = \"ex\", src = \"a\", x = 0, y = 0, w = 40, h = 8, divx = 10, digit = 4, ref = 71 },
  { id = \"r\", src = \"a\", x = 0, y = 0, w = 40, h = 8, divx = 10, digit = 4,
    value = function() n = n + 1 if n == 1 then return ms.number(300) end return ms.number(78) end },
}
skin.destination = {
  { id = \"ex\", dst = { { x = 0, y = 100, w = 4, h = 8 } } },
  { id = \"dot\", op = { 90 }, dst = { { x = 0, y = 300, w = 8, h = 8 } } },
  { id = \"r\", dst = { { x = 0, y = 120, w = 4, h = 8 } } },
  { id = \"dot\", draw = parts.raise, dst = { { x = 0, y = 310, w = 8, h = 8 } } },
  { id = \"dot\", dst = { { x = 0, y = 320, w = 8, h = 8 } },
    draw = function() n = n + 0 return ms.option(901) end },
  { id = \"dot\", draw = parts.import_only, dst = { { x = 0, y = 330, w = 8, h = 8 } } },
}
return skin
";

    /// [`NOTES_ENTRY`]'s module.
    const NOTES_PARTS: &str = "local ms = require(\"main_state\")
local k = 0
local M = {}
M.raise = function() local t = ms.text(9001) k = k + 1 error(\"s1032-marker\") end
M.import_only = function() k = k + 1 return skin_config.get_path(\"a.png\") ~= nil end
return M
";

    /// A skin folder holding `files` and the 64-pixel sheet `a.png`.
    fn skin_folder(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        image::RgbaImage::from_pixel(64, 64, image::Rgba([255; 4]))
            .save(d.path().join("a.png"))
            .unwrap();
        for (name, text) in files {
            std::fs::write(d.path().join(name), text).unwrap();
        }
        d
    }

    /// The survey of the result skin `entry` in `d`, its runtime frame's
    /// time budget out of reach: what the callbacks give is not the
    /// clock's to decide.
    fn result_survey(d: &tempfile::TempDir, entry: &str, local: bool) -> Survey {
        let a = args("root s.luaskin");
        let (f, choice, _, _) = facts(&a).unwrap();
        let f = ImportFacts {
            scene: ScreenKind::Result,
            ..f
        };
        survey_with(
            d.path(),
            entry,
            &f,
            &Cancel::new(),
            local,
            &choice,
            skin_beatoraja::lua::runtime::FrameBudget::Unlimited,
        )
    }

    /// The line and column (characters, from 1) where `needle` starts in
    /// `text`, found once.
    fn place(text: &str, needle: &str) -> (usize, usize) {
        assert_eq!(text.matches(needle).count(), 1, "{needle:?} once");
        let before = &text[..text.find(needle).unwrap()];
        (
            before.matches('\n').count() + 1,
            before.rsplit('\n').next().unwrap().chars().count() + 1,
        )
    }

    /// The report's runtime frame names each runtime note: an unanswered
    /// id with what the skin read in its place, a failed callback, an
    /// import-only call and its error, each by module index, line and
    /// column, in the order they came; it says the list is complete and
    /// that nothing stopped. No file name or Lua error is printed, and
    /// under `--local` each note's file follows it.
    #[test]
    fn a_runtime_frame_names_its_notes() {
        let d = skin_folder(&[("result.luaskin", NOTES_ENTRY), ("parts.lua", NOTES_PARTS)]);
        let s = result_survey(&d, "result.luaskin", false);
        assert_eq!(s.outcome, "imported");
        assert_eq!(s.outcomes.get("runtime"), Some(&4), "{:?}", s.outcomes);
        let at = |text: &str, module: usize, needle: &str| {
            let (l, c) = place(text, needle);
            format!("at module {module}, line {l}, column {c}")
        };
        let value = at(NOTES_ENTRY, 0, "function() n = n + 1");
        let raise = at(NOTES_PARTS, 1, "function() local t");
        let option = at(NOTES_ENTRY, 0, "function() n = n + 0");
        let import_only = at(NOTES_PARTS, 1, "function() k = k + 1 return");
        let want = [
            format!("  runtime note: number 300 unanswered (gave -2147483648) {value}"),
            format!("  runtime note: text 9001 unanswered (gave \"\") {raise}"),
            format!("  runtime note: callback error {raise}"),
            format!("  runtime note: option 901 unanswered (gave false) {option}"),
            format!("  runtime note: import-only call {import_only}"),
            format!("  runtime note: callback error {import_only}"),
        ];
        let printed = report(0, &s);
        let lines: Vec<&str> = printed
            .lines()
            .filter(|l| l.starts_with("  runtime note"))
            .collect();
        assert_eq!(
            lines[0], "  runtime notes: complete, stopped none",
            "{printed}"
        );
        assert_eq!(lines[1..], want, "{printed}");
        assert!(printed.contains(" notes 6 (+0) "), "{printed}");
        for hidden in ["result.luaskin", "parts.lua", "s1032-marker"] {
            assert!(!printed.contains(hidden), "{hidden}: {printed}");
        }
        // Under `--local`, each note is followed by its file.
        let s = result_survey(&d, "result.luaskin", true);
        let printed = report(0, &s);
        // The notes' block: the summary, each note and its file, up to the
        // consumer records (whose `local` lines follow them).
        let lines: Vec<&str> = printed
            .lines()
            .skip_while(|l| !l.starts_with("  runtime notes: "))
            .take_while(|l| l.starts_with("  runtime note") || l.starts_with("    local file"))
            .collect();
        let files = [
            "result.luaskin",
            "parts.lua",
            "parts.lua",
            "result.luaskin",
            "parts.lua",
            "parts.lua",
        ];
        let mut want_local = vec!["  runtime notes: complete, stopped none".to_owned()];
        for (w, f) in want.iter().zip(files) {
            want_local.push(w.clone());
            want_local.push(format!("    local file {f:?}"));
        }
        assert_eq!(lines, want_local, "{printed}");
        assert!(!printed.contains("s1032-marker"), "{printed}");
    }

    /// A result skin whose `count` draws each raise, one per line, then a
    /// number whose value reads ids 100001 to 100010 in one call: `count`
    /// + 10 notes in one frame.
    fn cap_skin(count: usize) -> String {
        let mut s = String::from(
            "local skin = { type = 7, name = \"t\", w = 1920, h = 1080 }
if not skin_config then return skin end
local ms = require(\"main_state\")
local k, c = 0, 0
skin.source = { { id = \"a\", path = \"a.png\" } }
skin.image = { { id = \"dot\", src = \"a\", x = 0, y = 0, w = 8, h = 8 } }
skin.value = {
  { id = \"ex\", src = \"a\", x = 0, y = 0, w = 40, h = 8, divx = 10, digit = 4, ref = 71 },
  { id = \"r\", src = \"a\", x = 0, y = 0, w = 40, h = 8, divx = 10, digit = 4,
    value = function() c = c + 1 for i = 1, 10 do ms.number(100000 + i) end return 0 end },
}
skin.destination = {
  { id = \"ex\", dst = { { x = 0, y = 100, w = 4, h = 8 } } },
  { id = \"dot\", op = { 90 }, dst = { { x = 0, y = 300, w = 8, h = 8 } } },
",
        );
        for _ in 0..count {
            s.push_str(
                "  { id = \"dot\", dst = { { x = 0, y = 0, w = 8, h = 8 } }, \
                 draw = function() k = k + 1 error(\"x\") end },\n",
            );
        }
        s.push_str(
            "  { id = \"r\", dst = { { x = 0, y = 120, w = 4, h = 8 } } },\n}\nreturn skin\n",
        );
        s
    }

    /// The report lists a full book's notes and no more, says it is
    /// incomplete with the occurrences past the cap, and keeps the first
    /// that came: the 4 090 errors, then ids 100001 to 100006. The control,
    /// five errors fewer, lists all 4 095 notes, every id, and is
    /// complete.
    #[test]
    fn the_report_lists_up_to_the_cap_and_says_it_is_incomplete() {
        let cap = skin_beatoraja::limits::MAX_NOTES;
        for (count, kept, ids, summary) in [
            (
                4_090,
                cap,
                6,
                format!(
                    "  runtime notes: incomplete (4 occurrences past the cap of {cap}), stopped none"
                ),
            ),
            (
                4_085,
                4_095,
                10,
                "  runtime notes: complete, stopped none".to_owned(),
            ),
        ] {
            let d = skin_folder(&[("s.luaskin", &cap_skin(count))]);
            let s = result_survey(&d, "s.luaskin", false);
            assert_eq!(s.outcome, "imported");
            assert_eq!(
                s.outcomes.get("runtime"),
                Some(&(count as u32 + 1)),
                "{:?}",
                s.outcomes
            );
            let printed = report(0, &s);
            let notes: Vec<&str> = printed
                .lines()
                .filter(|l| l.starts_with("  runtime note: "))
                .collect();
            assert_eq!(notes.len(), kept);
            assert!(printed.contains(&format!(" notes {kept} (+{}) ", count + 10 - kept)));
            assert!(printed.contains(&format!("{summary}\n")), "{count}");
            let errors = notes
                .iter()
                .filter(|l| l.contains("callback error"))
                .count();
            assert_eq!(errors, count);
            for i in 1..=10 {
                let listed = notes
                    .iter()
                    .any(|l| l.starts_with(&format!("  runtime note: number {} ", 100_000 + i)));
                assert_eq!(listed, i <= ids, "id {i} of {count}");
            }
        }
    }

    /// `--result dense` makes a result scene's view known, and a result
    /// skin that imports with it is drawn over it: its judge graph's chips,
    /// every bin's grey and channels, are in the frame, nothing dropped.
    #[test]
    fn a_result_import_with_the_result_flag_draws_its_judge_graph() {
        let a = args("--result dense root s.luaskin");
        let (f, choice, _, rest) = facts(&a).unwrap();
        assert!(matches!(f.result, Fact::Known(_)));
        assert!(choice.result.is_some());
        assert_eq!(rest, ["root", "s.luaskin"]);
        let d = tempfile::tempdir().unwrap();
        image::RgbaImage::from_pixel(64, 64, image::Rgba([255; 4]))
            .save(d.path().join("a.png"))
            .unwrap();
        std::fs::write(
            d.path().join("s.luaskin"),
            "local skin = { type = 7, name = \"t\", w = 1920, h = 1080 }\n\
             if not skin_config then return skin end\n\
             local ms = require(\"main_state\")\n\
             local gap = ms.number(178) < 0 and 0 or 10\n\
             skin.source = { { id = \"a\", path = \"a.png\" } }\n\
             skin.image = { { id = \"dot\", src = \"a\", x = 0, y = 0, w = 8, h = 8 } }\n\
             skin.value = { { id = \"ex\", src = \"a\", x = 0, y = 0, w = 40, h = 8, divx = 10, \
                 digit = 4, ref = 71 } }\n\
             skin.judgegraph = { { id = \"g\", type = 2 } }\n\
             skin.destination = {\n\
               { id = \"ex\", dst = { { x = 0, y = 100, w = 4, h = 8 } } },\n\
               { id = \"dot\", op = { 90 }, dst = { { x = gap, y = 300, w = 8, h = 8 } } },\n\
               { id = \"g\", dst = { { x = 0, y = 400, w = 520, h = 82 } } } }\n\
             return skin\n",
        )
        .unwrap();
        let s = survey_with(
            d.path(),
            "s.luaskin",
            &f,
            &Cancel::new(),
            false,
            &choice,
            skin_beatoraja::lua::runtime::FrameBudget::Unlimited,
        );
        assert_eq!(s.outcome, "imported");
        let frames = s.frames.unwrap();
        assert_eq!(frames.chips, 512 * 10);
        assert_eq!(frames.dropped, 0);
        assert!(frames.widget_quads >= 5_702);
        let printed = report(0, &s);
        assert!(printed.contains("  frames: widget charge "), "{printed}");
        // Without the flag the best's BP difference is unavailable: the
        // skin reading it while it loads stops the import.
        let plain_args = args("root s.luaskin");
        let plain = facts(&plain_args).unwrap();
        let s = survey_with(
            d.path(),
            "s.luaskin",
            &plain.0,
            &Cancel::new(),
            false,
            &plain.1,
            skin_beatoraja::lua::runtime::FrameBudget::Unlimited,
        );
        assert_ne!(s.outcome, "imported");
        assert!(s.frames.is_none());
    }

    /// A JSON result skin takes the JSON import, and with `--result dense`
    /// its gauge graph and distribution draw over the dense view: the
    /// gauge graph's back and every column's line, the distribution's
    /// cut columns, nothing dropped.
    #[test]
    fn a_json_result_skin_draws_its_graphs_over_the_dense_view() {
        let a = args("--result dense root s.json");
        let (_, choice, _, _) = facts(&a).unwrap();
        let d = tempfile::tempdir().unwrap();
        image::RgbaImage::from_pixel(64, 64, image::Rgba([255; 4]))
            .save(d.path().join("a.png"))
            .unwrap();
        std::fs::write(
            d.path().join("s.json"),
            r#"{"type": 7, "w": 1920, "h": 1080,
                "source": [{"id": "a", "path": "a.png"}],
                "image": [{"id": "dot", "src": "a", "x": 0, "y": 0, "w": 8, "h": 8}],
                "value": [{"id": "ex", "src": "a", "x": 0, "y": 0, "w": 40, "h": 8, "divx": 10, "digit": 4, "ref": 71}],
                "gaugegraph": [{"id": "gg"}],
                "timingdistributiongraph": [{"id": "td"}],
                "destination": [
                    {"id": "ex", "dst": [{"x": 0, "y": 100, "w": 4, "h": 8}]},
                    {"id": "dot", "op": [90], "dst": [{"x": 0, "y": 300, "w": 8, "h": 8}]},
                    {"id": "gg", "dst": [{"x": 0, "y": 500, "w": 576, "h": 200}]},
                    {"id": "td", "dst": [{"x": 0, "y": 800, "w": 301, "h": 100}]}]}"#,
        )
        .unwrap();
        let (f, ..) = facts(&a).unwrap();
        let root = d.path().to_str().unwrap();
        let s = super::survey_entry(
            root,
            "s.json",
            &f,
            &Cancel::new(),
            false,
            &choice,
            skin_beatoraja::lua::runtime::FrameBudget::Unlimited,
        );
        assert_eq!(s.outcome, "imported");
        assert_eq!(s.kind, Some(ScreenKind::Result));
        let frames = s.frames.unwrap();
        assert_eq!(frames.dropped, 0);
        // The two graphs and the four-digit number.
        assert_eq!(frames.widget_quads, 1_443 + 1_516 + 4);
        // Both graphs drew: at least two pieces of each of the gauge graph's
        // 288 line columns and of the distribution's 301 barred
        // columns.
        assert!(frames.most > 288 * 2 + 301 * 2, "{}", frames.most);
        assert!(
            survey_json(d.path(), "s.json", &Choice::default())
                .frames
                .is_none()
        );
    }

    #[test]
    fn local_is_a_flag_of_its_own_among_the_others() {
        for a in ["--local root s", "--autoplay on --local --level 3 root s"] {
            let a = args(a);
            let (_, _, local, rest) = facts(&a).unwrap();
            assert!(local);
            assert_eq!(rest, ["root", "s"]);
        }
    }

    #[test]
    fn options_and_files_are_named_in_pairs() {
        let a = args("--option fc on --local --file frame x --option g y root s");
        let (_, choice, local, rest) = facts(&a).unwrap();
        assert!(local);
        assert_eq!(rest, ["root", "s"]);
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(choice.options, [pair("fc", "on"), pair("g", "y")]);
        assert_eq!(choice.files, [pair("frame", "x")]);
    }

    #[test]
    fn a_bad_flag_or_value_is_refused() {
        for a in [
            "--level x root s",
            "--level 2147483648 root s",
            "--level",
            "--total x root s",
            "--total 2147483648 root s",
            "--notes -x root s",
            "--notes",
            "--autoplay maybe root s",
            "--class 2 root s",
            "--result ready root s",
            "--rank 2 root s",
            "--other 1 root s",
            "--locals root s",
        ] {
            assert!(facts(&args(a)).is_none(), "{a}");
        }
    }

    fn consumer(disposition: &str, local: Option<Local>) -> Consumer {
        Consumer {
            at: Some((1, 7, 3)),
            field: "draw",
            role: "decorative".to_owned(),
            disposition: disposition.to_owned(),
            reason: None,
            local,
        }
    }

    fn element(index: usize, kind: &str) -> Option<Element> {
        Some(Element {
            index,
            id: Some("x".to_owned()),
            kind: Some(kind.to_owned()),
        })
    }

    fn lowered(src: &str, guards: &[&'static str], constant: bool) -> Option<Lowered> {
        Some(Lowered {
            src: src.to_owned(),
            guards: guards.to_vec(),
            constant,
            literal: None,
        })
    }

    #[test]
    fn without_local_detail_the_report_is_unchanged() {
        let s = Survey {
            outcome: "imported".to_owned(),
            consumers: vec![consumer("lowered", None)],
            ..Survey::default()
        };
        assert_eq!(
            report(0, &s),
            "skin 0: imported\n  kind: none\n  modules: 0\n  \
             usage: instructions 0 host calls 0 native work 0 loads 0 (require 0, dofile 0 (absent 0)) \
             input bytes 0 protected calls 0 metatables 0 peak memory 0 \
             ast nodes 0 captures 0 expanded 0\n  \
             root script: 0\n  root unread: 0\n  \
             consumer module 1, line 7: draw decorative lowered\n"
        );
    }

    #[test]
    fn a_valid_choice_without_local_detail_prints_nothing_new() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("s.luaskin"),
            "local skin = { type = 0, name = \"t\", w = 1920, h = 1080,\n\
               property = { { name = \"fc\", item = { { name = \"off\", op = 905 }, { name = \"on\", op = 906 } } } },\n\
               filepath = { { name = \"bg\", path = \"*.png\", def = \"a\" } } }\n\
             if not skin_config then return skin end\n\
             skin.destination = { { id = -110, dst = { { w = 64, h = 64 } } } }\n\
             return skin\n",
        )
        .unwrap();
        for name in ["a.png", "b.png"] {
            std::fs::write(d.path().join(name), []).unwrap();
        }
        // The command line's own flags, as `main` passes them on.
        let run = |line: &str| {
            let a = args(line);
            let (_, choice, local, _) = facts(&a).unwrap();
            let s = survey_with(
                d.path(),
                "s.luaskin",
                &ImportFacts::unavailable(ScreenKind::Play),
                &Cancel::new(),
                local,
                &choice,
                skin_beatoraja::lua::runtime::FrameBudget::Unlimited,
            );
            report(0, &s)
        };
        let plain = run("root s");
        assert!(plain.starts_with("skin 0: imported\n"), "{plain}");
        let named = run("--option fc on --file bg b.png root s");
        assert_eq!(named, plain);
        for private in ["resolved", "destination", "fc", "bg", "b.png"] {
            assert!(!named.contains(private), "{private} in {named}");
        }
    }

    /// A play skin's report prints its declared ending as read: the
    /// margin and the fade-out in ms, a negative fade-out read as 0.
    #[test]
    fn a_play_skins_report_prints_its_ending() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("s.luaskin"),
            "local skin = { type = 0, name = \"t\", w = 1920, h = 1080 }\n\
             if not skin_config then return skin end\n\
             skin.finishmargin = 3000\n\
             skin.fadeout = -250\n\
             skin.destination = { { id = -110, dst = { { w = 64, h = 64 } } } }\n\
             return skin\n",
        )
        .unwrap();
        let s = survey_with(
            d.path(),
            "s.luaskin",
            &ImportFacts::unavailable(ScreenKind::Play),
            &Cancel::new(),
            false,
            &Choice::default(),
            skin_beatoraja::lua::runtime::FrameBudget::Unlimited,
        );
        let out = report(0, &s);
        assert!(
            out.contains("\n  ending: finishmargin 3000 ms, fadeout 0 ms\n"),
            "{out}"
        );
    }

    /// A play skin's report counts its elements per timer and gives its
    /// atlas plan under the device's limits in each variant: timer 2, the
    /// fade-out, counts under its schema name.
    #[test]
    fn a_play_skins_report_counts_its_timers_and_plans_its_atlas() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("s.luaskin"),
            "local skin = { type = 0, name = \"t\", w = 1920, h = 1080 }\n\
             if not skin_config then return skin end\n\
             skin.destination = {\n\
               { id = -110, timer = 3, dst = { { w = 64, h = 64 } } },\n\
               { id = -110, timer = 3, dst = { { w = 32, h = 32 } } },\n\
               { id = -110, timer = 2, dst = { { w = 64, h = 64 } } },\n\
               { id = -110, dst = { { w = 16, h = 16 } } },\n\
             }\n\
             return skin\n",
        )
        .unwrap();
        let s = survey_with(
            d.path(),
            "s.luaskin",
            &ImportFacts::unavailable(ScreenKind::Play),
            &Cancel::new(),
            false,
            &Choice::default(),
            skin_beatoraja::lua::runtime::FrameBudget::Unlimited,
        );
        let out = report(0, &s);
        assert!(
            out.contains("\n  elements: 4 (timers: fadeout 1, failed 2, screen 1)\n"),
            "{out}"
        );
        for variant in ["Lo", "Hi"] {
            let head = format!("\n  atlas: {variant} kept (text false, chart false): side ");
            let at = out
                .find(&head)
                .unwrap_or_else(|| panic!("{variant}: {out}"));
            let line = out[at + 1..].lines().next().unwrap();
            assert!(
                line.ends_with(&format!(" of {}", skin_model::MAX_ATLAS_TEXELS)),
                "{line}"
            );
        }
        assert!(!out.contains("no chart layer"), "{out}");
    }

    /// An element on a compiled timer callback counts under `program`,
    /// apart from built-in and `when` timers, and the total counts it.
    #[test]
    fn a_compiled_timer_callback_counts_as_program() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("s.luaskin"),
            "local skin = { type = 0, name = \"t\", w = 1920, h = 1080 }\n\
             if not skin_config then return skin end\n\
             local state = 5000000\n\
             local function timer() state = state return state end\n\
             skin.destination = {\n\
               { id = -110, timer = 3, dst = { { w = 64, h = 64 } } },\n\
               { id = -110, timer = timer, dst = { { w = 64, h = 64 } } },\n\
               { id = -110, timer = timer, dst = { { w = 32, h = 32 } } },\n\
               { id = -110, dst = { { w = 16, h = 16 } } },\n\
             }\n\
             return skin\n",
        )
        .unwrap();
        let s = survey_with(
            d.path(),
            "s.luaskin",
            &ImportFacts::unavailable(ScreenKind::Play),
            &Cancel::new(),
            false,
            &Choice::default(),
            skin_beatoraja::lua::runtime::FrameBudget::Unlimited,
        );
        let out = report(0, &s);
        assert!(
            out.contains("\n  elements: 4 (timers: failed 1, program 2, screen 1)\n"),
            "{out}"
        );
    }

    #[test]
    fn local_detail_lists_the_configuration_and_each_destination() {
        let s = Survey {
            resolved: Some(Resolved {
                options: vec![(Some("fc".to_owned()), Some("on".to_owned()), Some(906))],
                files: vec![
                    (Some("frame".to_owned()), Some("x".to_owned())),
                    (None, None),
                ],
            }),
            destinations: vec![
                DestinationEntry {
                    index: 3,
                    id: Some("lv".to_owned()),
                    kind: Some("Value".to_owned()),
                    became: Became::Dropped,
                    elements: 1..1,
                    notes: vec![DestinationNote {
                        at: Some(("play.lua".to_owned(), 0, 601)),
                        severity: Severity::Dropped,
                        kind: NoteKind::UnsupportedProperty {
                            kind: PropertyKind::Integer,
                            id: Some(96),
                        },
                    }],
                    suppressed: 0,
                },
                DestinationEntry {
                    index: 4,
                    id: Some("i".to_owned()),
                    kind: Some("Image".to_owned()),
                    became: Became::Retained,
                    elements: 1..3,
                    notes: Vec::new(),
                    suppressed: 2,
                },
                DestinationEntry {
                    index: 5,
                    id: None,
                    kind: None,
                    became: Became::NotReached,
                    elements: 3..3,
                    notes: Vec::new(),
                    suppressed: 0,
                },
            ],
            ..Survey::default()
        };
        let out = report(0, &s);
        let got: Vec<&str> = out
            .lines()
            .filter(|l| {
                l.starts_with("  resolved")
                    || l.starts_with("  destination")
                    || l.starts_with("    note")
            })
            .collect();
        assert_eq!(
            got,
            [
                "  resolved option Some(\"fc\") Some(\"on\") Some(906)",
                "  resolved file Some(\"frame\") Some(\"x\")",
                "  resolved file None None",
                "  destination 3 \"lv\" Value Dropped",
                "    note Dropped an unsupported Integer property 96 file \"play.lua\" line 0 column 601",
                "  destination 4 \"i\" Image Retained elements 1..3 suppressed 2",
                "  destination 5 - - NotReached",
            ]
        );
    }

    #[test]
    fn local_detail_follows_each_record() {
        let records = [
            (
                "replaced Unmapped main_state.number 425",
                Local {
                    file: "parts/m.lua".to_owned(),
                    element: element(0, "Image"),
                    lowered: None,
                },
                "    local file \"parts/m.lua\" element 0 Image id \"x\"",
            ),
            (
                "replaced Consumer image set value",
                Local {
                    file: "s.luaskin".to_owned(),
                    element: element(4, "ImageSet"),
                    lowered: None,
                },
                "    local file \"s.luaskin\" element 4 ImageSet id \"x\"",
            ),
            (
                "lowered",
                Local {
                    file: "s.luaskin".to_owned(),
                    element: element(1, "Image"),
                    lowered: lowered("false", &[], true),
                },
                "    local file \"s.luaskin\" element 1 Image id \"x\" lowered constant \"false\"",
            ),
            (
                "lowered",
                Local {
                    file: "s.luaskin".to_owned(),
                    element: element(2, "Gauge"),
                    lowered: lowered("(gauge.kind == ex_hard)", &["gauge.valid"], false),
                },
                "    local file \"s.luaskin\" element 2 Gauge id \"x\" \
                 lowered expression \"(gauge.kind == ex_hard)\" guards \"gauge.valid\"",
            ),
            (
                "classified only",
                Local {
                    file: "s.luaskin".to_owned(),
                    element: None,
                    lowered: None,
                },
                "    local file \"s.luaskin\" element -",
            ),
        ];
        let s = Survey {
            consumers: records
                .iter()
                .map(|(d, l, _)| consumer(d, Some(l.clone())))
                .collect(),
            ..Survey::default()
        };
        let out = report(0, &s);
        let got: Vec<&str> = out
            .lines()
            .filter(|l| l.starts_with("  consumer") || l.starts_with("    local"))
            .collect();
        let mut want = Vec::new();
        for (d, _, line) in &records {
            want.push(format!("  consumer module 1, line 7: draw decorative {d}"));
            want.push((*line).to_owned());
        }
        assert_eq!(got, want);
    }
}
