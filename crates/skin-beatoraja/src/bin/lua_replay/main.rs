//! The offline replay harness (design.md "beatoraja Lua Skins", the
//! reference executor; docs/stage3.md S7-06e), for the developer's PC:
//! `lua_replay [--autoplay on|off] [--class veryhard|hard|normal|easy|veryeasy|none]
//! [--level <n>] [--option <name> <item>]... [--file <name> <candidate>]...
//! [--script full|mixed|rounds|closing] [--total <n>|unavailable] [--notes <n>|unavailable]
//! [--perturb <id>=<delta>]... [--isolation <file>] [--local] [--all] [--walk] <root> <entry> [<root> <entry>]...`
//!
//! The import's chart facts are the script chart's gauge total and note
//! count, as an attempt's are; `--total` and `--notes` replace them, and
//! `unavailable` leaves a play text's read of them unfolded.
//!
//! Each play skin is imported twice. The production import's frames are
//! built over a self-made chart that the evaluator plays by the script,
//! the program's trace recorded ([`production`]); the reference import
//! keeps its configured pass's VM, where each installed object of a
//! modelled kind is prepared every frame by the source's own path, the
//! host answering from the recorded frame inputs ([`reference`]). The
//! comparator matches every source invocation with an agreeing production
//! invocation or the record production made of that occurrence, and every
//! production invocation with a source invocation ([`production::compare`]).
//!
//! It prints, per skin, the counts, what was attributed and listed, the
//! roots the reference could not run to their end, and every finding,
//! located by destination index, field and line; file names only under
//! `--local`. The exit status is 1 when any skin disagrees, 2 on a usage
//! error or when the two imports differ.
//!
//! `--walk` replays each skin's configurations as `lua_report --walk`
//! numbers them, the default and each catalogue row toggled alone
//! ([`catalogue`]), each printed under its index, then lists per skin the
//! indices that disagreed, were unselectable or did not compare;
//! `lua_report --catalogue` names a row. It takes no `--option` or `--file`.
//! A header not read is configuration 0, not compared, and a panic is
//! printed as `panic` alone, its configuration not compared. Its exit
//! status is 2 when any configuration was unselectable or not compared,
//! whether or not another disagrees, else 1 when one disagrees.

#[path = "../lua_report/catalogue.rs"]
mod catalogue;
mod hints;
mod inputs;
mod isolation;
#[cfg(test)]
mod lowered_tests;
mod observed;
#[cfg(test)]
mod observer_tests;
#[path = "../lua_report/panics.rs"]
mod panics;
mod production;
mod reference;
mod report;
#[cfg(test)]
mod rounds_tests;
mod script;
#[cfg(test)]
mod slider_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod text_tests;
mod walk;
#[cfg(test)]
mod walk_tests;

use std::io::Write as _;
use std::path::Path;

use skin_beatoraja::lua::facts::{Fact, ImportFacts, JudgeClass};
use skin_beatoraja::{Cancel, Config, LuaHeader, LuaOutcome, read_lua_header};
use skin_model::ScreenKind;

use crate::report::Report;
use crate::script::Script;

const USAGE: &str = "usage: lua_replay [--autoplay on|off] \
     [--class veryhard|hard|normal|easy|veryeasy|none] [--level <n>] \
     [--option <name> <item>]... [--file <name> <candidate>]... [--script full|mixed|rounds|closing] \
     [--total <n>|unavailable] [--notes <n>|unavailable] [--perturb <id>=<delta>]... [--isolation <file>] [--local] [--all] [--walk] <root> <entry> [<root> <entry>]...";

/// What the flags ask for.
#[derive(Debug)]
pub struct Options {
    /// The facts the flags give; the chart's are [`Self::import_facts`]'s.
    pub facts: ImportFacts,
    /// `--total`'s gauge total, else the script chart's.
    pub total: Option<Fact<i32>>,
    /// `--notes`'s note count, else the script chart's.
    pub notes: Option<Fact<i32>>,
    pub options: Vec<(String, String)>,
    pub files: Vec<(String, String)>,
    pub script: Script,
    pub perturb: Vec<(i32, i32)>,
    pub isolation: Vec<isolation::Entry>,
    pub local: bool,
    /// Every finding printed, not only the first [`report::SHOWN`].
    pub all: bool,
    /// Every configuration replayed ([`walk`]).
    pub walk: bool,
    /// A test's override of one practice page's point (its ordinal, the
    /// point).
    #[cfg(test)]
    pub page_point: Option<(usize, i32)>,
    /// `number` ids a test makes unanswered on every frame.
    #[cfg(test)]
    pub deny: Vec<i32>,
    /// The `--walk` configuration a test makes panic.
    #[cfg(test)]
    pub panic_at: Option<usize>,
}

/// The options the flags at the front of `args` give, and the arguments
/// after them; `None` for a flag it does not read.
fn parse(mut args: &[String]) -> Option<(Options, &[String])> {
    let mut o = Options {
        facts: ImportFacts::unavailable(ScreenKind::Play),
        total: None,
        notes: None,
        options: Vec::new(),
        files: Vec::new(),
        script: Script::full(),
        perturb: Vec::new(),
        isolation: Vec::new(),
        local: false,
        all: false,
        walk: false,
        #[cfg(test)]
        page_point: None,
        #[cfg(test)]
        deny: Vec::new(),
        #[cfg(test)]
        panic_at: None,
    };
    loop {
        match args {
            [flag, name, item, rest @ ..] if flag == "--option" => {
                o.options.push((name.clone(), item.clone()));
                args = rest;
            }
            [flag, name, candidate, rest @ ..] if flag == "--file" => {
                o.files.push((name.clone(), candidate.clone()));
                args = rest;
            }
            [flag, rest @ ..] if flag == "--local" => {
                o.local = true;
                args = rest;
            }
            [flag, rest @ ..] if flag == "--all" => {
                o.all = true;
                args = rest;
            }
            [flag, rest @ ..] if flag == "--walk" => {
                o.walk = true;
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--script" => {
                o.script = Script::named(v)?;
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--total" => {
                o.total = Some(chart_fact(v)?);
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--notes" => {
                o.notes = Some(chart_fact(v)?);
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--perturb" => {
                let (id, d) = v.split_once('=')?;
                o.perturb.push((id.parse().ok()?, d.parse().ok()?));
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--isolation" => {
                let text = std::fs::read_to_string(v).ok()?;
                o.isolation = isolation::parse(&text).ok()?;
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--autoplay" => {
                o.facts.autoplay = Fact::Known(match v.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return None,
                });
                args = rest;
            }
            [flag, v, rest @ ..] if flag == "--level" => {
                o.facts.play_level = Fact::Known(v.parse().ok()?);
                args = rest;
            }
            [flag, c, rest @ ..] if flag == "--class" => {
                o.facts.judge_class = Fact::Known(match c.as_str() {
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
            _ if o.walk && !(o.options.is_empty() && o.files.is_empty()) => return None,
            rest => return Some((o, rest)),
        }
    }
}

/// A chart fact's flag value: a number, or `unavailable`.
fn chart_fact(v: &str) -> Option<Fact<i32>> {
    if v == "unavailable" {
        Some(Fact::Unavailable)
    } else {
        v.parse().ok().map(Fact::Known)
    }
}

impl Options {
    /// The import's facts: the flags', with the chart's gauge total and
    /// note count the script chart's as the player's attempt makes them
    /// (`game::song_total`, [`skin_model::chart_notes`]), unless a flag
    /// gives them.
    pub fn import_facts(&self) -> ImportFacts {
        let chart = self.script.chart();
        ImportFacts {
            total: self.total.unwrap_or_else(|| {
                Fact::Known(game::song_total(
                    &chart,
                    chart.ln_mode_in_effect(bms_model::LnMode::Ln),
                ))
            }),
            chart_notes: self.notes.unwrap_or_else(|| {
                Fact::Known(skin_model::chart_notes(
                    &chart,
                    chart.ln_mode_in_effect(bms_model::LnMode::Ln),
                ))
            }),
            ..self.facts
        }
    }
}

/// Why a replay did not compare.
#[derive(Debug)]
pub enum Stop {
    /// The skin did not import, or its frames did not build.
    Failed(String),
    /// The reference import differs from production's.
    Differs,
}

/// Replays the play skin at `entry` under `root` with `o`.
///
/// # Errors
///
/// [`Stop`].
pub fn replay(root: &Path, entry: &str, o: &Options) -> Result<Report, Stop> {
    let h = header(root, entry)?;
    replay_named(root, &h, &o.options, &o.files, o)
}

/// The Lua header of the skin at `entry` under `root`.
///
/// # Errors
///
/// [`Stop::Failed`] when it is not read.
pub fn header(root: &Path, entry: &str) -> Result<LuaHeader, Stop> {
    read_lua_header(root, entry, &Cancel::new()).map_err(|e| Stop::Failed(format!("header: {e}")))
}

/// Replays `h`, read from `root`, with the options and file choices
/// named, under `o`'s facts and script.
///
/// # Errors
///
/// [`Stop`].
pub fn replay_named(
    root: &Path,
    h: &LuaHeader,
    options: &[(String, String)],
    files: &[(String, String)],
    o: &Options,
) -> Result<Report, Stop> {
    let fail = |e: String| Stop::Failed(e);
    let cancel = Cancel::new();
    let config = Config::named(
        h.header(),
        options.iter().map(|(a, b)| (a.as_str(), b.as_str())),
        files.iter().map(|(a, b)| (a.as_str(), b.as_str())),
    )
    .map_err(|e| fail(format!("configuration: {e:?}")))?;
    let facts = o.import_facts();
    let (out, recorded) = h.import_recorded(&config, &facts, &cancel);
    let skin = match out.map_err(|e| fail(format!("import: {e}")))? {
        LuaOutcome::Imported(i) => i.imported.skin,
        LuaOutcome::Pending(p) => return Err(fail(format!("pending {:?}", p.pending))),
    };
    let level = match o.facts.play_level {
        Fact::Known(n) => Some(n),
        _ => None,
    };
    let (prod, inputs) = production::record(&skin, recorded, &o.script, level).map_err(fail)?;
    let mut checked = false;
    let mut differs = false;
    // Each round's reference: a fresh import, checked against production's
    // once.
    let fresh = || -> Result<reference::Fresh, String> {
        let (out, rec, vm) = h.import_reference(&config, &facts, &cancel);
        let structure = match out.map_err(|e| format!("reference import: {e}"))? {
            LuaOutcome::Imported(i) => i.imported.skin.program_structure(),
            LuaOutcome::Pending(p) => return Err(format!("pending {:?}", p.pending)),
        };
        let vm = vm.ok_or_else(|| "the reference kept no VM".to_owned())?;
        if !checked {
            checked = true;
            if !prod.same_import(&rec, &structure) {
                differs = true;
                return Err("differs".into());
            }
        }
        for &(id, d) in &o.perturb {
            vm.perturb(id, d);
        }
        #[cfg(test)]
        for &id in &o.deny {
            vm.deny(id);
        }
        Ok(reference::Fresh {
            vm,
            items: rec.items,
            sources: rec.sources,
        })
    };
    #[cfg(test)]
    let page_point = o.page_point;
    #[cfg(not(test))]
    let page_point = None;
    let observed = reference::run_rounds(&inputs, fresh, page_point);
    if differs {
        return Err(Stop::Differs);
    }
    let mut observed = observed.map_err(fail)?;
    observed.root = root.to_path_buf();
    Ok(production::compare::compare(&prod, &observed, &o.isolation))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((o, rest)) = parse(&args) else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    if rest.is_empty() || rest.len() % 2 != 0 {
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    if o.walk {
        panics::quiet_panics(std::io::stderr());
    }
    let mut status = 0;
    for (i, pair) in rest.chunks(2).enumerate() {
        let [root, entry] = pair else { continue };
        if o.walk {
            let walked = walk::walk(Path::new(root), entry, &o, &mut |k, c| {
                print!("{}", walk::block(i, k, c, &o));
                let _ = std::io::stdout().flush();
            });
            let (line, s) = walk::summary(i, &walked);
            print!("{line}");
            status = status.max(s);
            continue;
        }
        match replay(Path::new(root), entry, &o) {
            Ok(r) => {
                print!("{}", r.text(i, o.local, o.all));
                if !r.passes() {
                    status = status.max(1);
                }
            }
            Err(Stop::Failed(e)) => {
                println!("skin {i}\nfailed: {}", if o.local { e } else { "-".into() });
                status = 2;
            }
            Err(Stop::Differs) => {
                println!("skin {i}\nthe reference import differs from production's");
                status = 2;
            }
        }
    }
    std::process::exit(status);
}
