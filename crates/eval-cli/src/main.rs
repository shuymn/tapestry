mod args;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::Path;
use std::process::ExitCode;

use bms_model::Chart;
use bms_parser::LoadOptions;
use replay::verify::{Coverage, ReEvaluation, admit, evaluate_record, load_recorded_chart};
use replay::{DecodeLimits, Incomplete, PlayRecord};
use rules::{GaugeValue, RulePreset};

const EVAL_MEMORY: usize = 512 << 20;

fn main() -> ExitCode {
    let args = match args::parse(std::env::args_os().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("eval-cli: {e}\n{}", args::USAGE);
            return ExitCode::from(2);
        }
    };
    let args = match args {
        args::Command::Evaluate(args) => args,
        args::Command::Export { built_in, path } => {
            return match export(&built_in, &path) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("eval-cli: {}: {e}", shown(&path));
                    ExitCode::from(1)
                }
            };
        }
    };
    let mut out = io::BufWriter::new(io::stdout().lock());
    let result = run(&args, &mut out).and_then(|all| {
        out.flush().map_err(|e| format!("stdout: {e}"))?;
        Ok(all)
    });
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("eval-cli: {e}");
            ExitCode::from(1)
        }
    }
}

struct Choice {
    label: String,
    preset: Option<RulePreset>,
}

fn run(args: &args::Args, out: &mut impl io::Write) -> Result<bool, String> {
    let choices = if args.presets.is_empty() {
        vec![Choice {
            label: "recorded preset".to_owned(),
            preset: None,
        }]
    } else {
        args.presets
            .iter()
            .map(|path| {
                let preset = read_preset(path).map_err(|e| format!("{}: {e}", shown(path)))?;
                Ok(Choice {
                    label: format!("preset {}", shown(path)),
                    preset: Some(preset),
                })
            })
            .collect::<Result<_, String>>()?
    };
    let chart_bytes =
        read_chart(&args.chart).map_err(|e| format!("{}: {e}", shown(&args.chart)))?;
    let chart_dir = chart_dir(&args.chart);
    check_chart_loads(args, &chart_bytes, chart_dir)
        .map_err(|e| format!("{}: {e}", shown(&args.chart)))?;
    let write = |e: io::Error| format!("stdout: {e}");
    let mut all = true;
    for path in &args.records {
        let name = shown(path);
        let verified = verified(path, &chart_bytes, chart_dir);
        for choice in &choices {
            let line = verified
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|(record, chart)| evaluated(record, chart, choice.preset.as_ref()));
            match line {
                Ok(line) => writeln!(out, "{name} | {} | {line}", choice.label),
                Err(reason) => {
                    all = false;
                    writeln!(out, "{name} | {} | refused: {reason}", choice.label)
                }
            }
            .map_err(write)?;
        }
    }
    Ok(all)
}

// `Path::parent` of a bare file name is the empty path, not `.`.
fn chart_dir(chart: &Path) -> &Path {
    chart
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn read_chart(path: &Path) -> Result<Vec<u8>, String> {
    let limit = LoadOptions::default().limits.max_file_bytes;
    let bytes = read_bounded(path, limit)?;
    if bytes.len() > limit {
        return Err(format!(
            "the file is larger than {limit} bytes, the largest chart accepted"
        ));
    }
    Ok(bytes)
}

fn check_chart_loads(args: &args::Args, bytes: &[u8], dir: &Path) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    let mut seeds: Vec<u64> = args
        .records
        .iter()
        .filter_map(|path| decoded(path).ok())
        .map(|record| record.chart.random_seed)
        .filter(|&seed| seen.insert(seed))
        .collect();
    if seeds.is_empty() {
        seeds.push(LoadOptions::default().seed);
    }
    let mut first = None;
    for seed in seeds {
        let opts = LoadOptions {
            seed,
            ..LoadOptions::default()
        };
        match bms_parser::load_bms(bytes, dir, &opts) {
            Ok(_) => return Ok(()),
            Err(e) => {
                first.get_or_insert(e);
            }
        }
    }
    Err(first.map_or_else(String::new, |e| chain(&e)))
}

fn verified(
    path: &Path,
    chart_bytes: &[u8],
    chart_dir: &Path,
) -> Result<(PlayRecord, Chart), String> {
    let record = decoded(path)?;
    let chart = load_recorded_chart(&record, chart_bytes, chart_dir).map_err(|e| chain(&e))?;
    Ok((record, chart))
}

fn decoded(path: &Path) -> Result<PlayRecord, String> {
    let limits = DecodeLimits::STANDARD;
    let bytes = read_bounded(path, limits.max_compressed)?;
    if bytes.len() > limits.max_compressed {
        return Err(format!(
            "the file is larger than {} bytes, the largest record accepted",
            limits.max_compressed
        ));
    }
    let record = replay::decode(&bytes, &limits).map_err(|e| chain(&e))?;
    if !record.played() {
        return Err(chain(&replay::verify::VerifyError::NoPlayedAttempt));
    }
    if let Some(why) = incomplete(record.status.incomplete) {
        return Err(format!("the record's input is incomplete ({why})"));
    }
    Ok(record)
}

fn evaluated(
    record: &PlayRecord,
    chart: &Chart,
    preset: Option<&RulePreset>,
) -> Result<String, String> {
    let preset = match preset {
        Some(p) => Cow::Borrowed(p),
        None => Cow::Owned(
            RulePreset::from_canonical_bytes(&record.preset.canonical_bytes)
                .map_err(|e| chain(&e))?,
        ),
    };
    admit(record, chart, &preset, EVAL_MEMORY).map_err(|e| chain(&e))?;
    let r = evaluate_record(record, chart, Some(&preset)).map_err(|e| chain(&e))?;
    Ok(result_line(&r, &preset))
}

fn incomplete(i: Incomplete) -> Option<String> {
    let why: Vec<&str> = [
        (i.overflow, "overflow"),
        (i.source_limit, "source limit"),
        (i.suspend, "suspend"),
        (i.input_failed, "input failed"),
    ]
    .into_iter()
    .filter_map(|(set, name)| set.then_some(name))
    .collect();
    (!why.is_empty()).then(|| why.join(", "))
}

fn result_line(r: &ReEvaluation, preset: &RulePreset) -> String {
    let mut line = if r.as_played { "as played" } else { "what-if" }.to_owned();
    match r.coverage {
        Coverage::Recorded => {}
        Coverage::NoInputAfter(t) => {
            let _ = write!(line, ", no input after {}", seconds(t.0));
        }
        Coverage::EndedMidway(t) => {
            let _ = write!(line, ", ended midway at {}", seconds(t.0));
        }
    }
    let t = &r.evaluation.tally;
    let c = &t.counts;
    let _ = write!(
        line,
        " | perfect {} great {} good {} bad {} poor {} | ex {} | bp {} | max combo {}",
        c.perfect, c.great, c.good, c.bad, c.poor, t.ex_score, t.bp, t.max_combo
    );
    for (g, rule) in r.evaluation.gauges.iter().zip(&preset.gauges) {
        let _ = write!(
            line,
            " | {} {} {}",
            escaped(&rule.id),
            percent(g.value),
            if g.cleared { "cleared" } else { "not cleared" }
        );
    }
    line
}

fn seconds(us: i64) -> String {
    let sign = if us < 0 { "-" } else { "" };
    let a = us.unsigned_abs();
    format!("{sign}{}.{:03} s", a / 1_000_000, a % 1_000_000 / 1_000)
}

fn percent(v: GaugeValue) -> String {
    let sign = if v.0 < 0 { "-" } else { "" };
    let a = v.0.unsigned_abs();
    let unit = GaugeValue::PERCENT.unsigned_abs();
    format!("{sign}{}.{:03}%", a / unit, a % unit / (unit / 1_000))
}

fn read_preset(arg: &Path) -> Result<RulePreset, String> {
    if let Some(p) = arg.to_str().and_then(rules::built_in) {
        return Ok(p);
    }
    rules_toml::read_preset_file(arg)
        .map(|(preset, _)| preset)
        .map_err(|e| chain(&e.cause))
}

fn export(name: &str, path: &Path) -> Result<(), String> {
    let preset = rules::built_in(name).ok_or_else(|| {
        format!(
            "`{}` is not a built-in preset ({})",
            escaped(name),
            rules::BUILT_IN_PRESETS.join(", ")
        )
    })?;
    rules_toml::user_preset_name(path).map_err(|e| chain(&e))?;
    let text = rules_toml::preset_to_toml(&preset);
    // `create_new` refuses an existing file in the same step that creates it.
    let mut file = fs::File::options()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    // Never removed once created: another process may have replaced it.
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("{e}; the file may be partly written"))
}

fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let limit = u64::try_from(limit).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(limit.saturating_add(1)).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

fn chain(e: &(dyn Error + 'static)) -> String {
    let mut s = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        let _ = write!(s, ": {c}");
        cause = c.source();
    }
    escaped(&s)
}

fn shown(path: &Path) -> String {
    escaped(&path.display().to_string())
}

fn escaped(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use rules::GaugeValue;

    use super::{escaped, percent, seconds};

    #[test]
    fn times_and_gauges_truncate_to_their_last_digit() {
        assert_eq!(seconds(4_180_999), "4.180 s");
        assert_eq!(seconds(-1_500), "-0.001 s");
        assert_eq!(percent(GaugeValue::FULL), "100.000%");
        assert_eq!(
            percent(GaugeValue(80 * GaugeValue::PERCENT + 1_299)),
            "80.012%"
        );
    }

    #[test]
    fn control_characters_are_escaped() {
        assert_eq!(escaped("a\nb\tc\\d"), "a\\nb\\tc\\d");
    }
}
