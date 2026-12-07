//! The command line, parsed into a [`Command`] before anything runs.
//!
//! Parsing opens no file, device, window or log: a [`UsageError`] is found
//! before any of them, and `main` prints it and exits 2. Development
//! options exist only with the `dev-tools` feature, so a production build
//! reports them as it reports any other unknown argument.

use std::ffi::OsString;
use std::path::PathBuf;

use lexopt::{Arg, Parser};

pub const USAGE: &str = "usage: tapestry [--auto] | tapestry play [--auto] <chart.bms> | tapestry keys | tapestry table import <header.json> [--data <data.json>] | tapestry table list | tapestry table remove <name> | tapestry --version";

/// What the command line asks for.
#[derive(Debug)]
pub enum Command {
    /// No command, or `--auto` alone: song selection.
    Select(Select),
    /// `--version`.
    Version,
    /// `keys`: the key config.
    Keys(Keys),
    /// `play <chart>`.
    Play(Play),
    Table(Table),
    /// `--dev-tools-probe`.
    #[cfg(feature = "dev-tools")]
    DevToolsProbe,
    /// `measure play [--perfect] <chart>`.
    #[cfg(feature = "dev-tools")]
    Measure {
        chart: PathBuf,
        perfect: bool,
    },
    /// `measure select`: song selection under a PresentMon capture, each
    /// select and result screen lifetime counted (the S7-07d gate).
    #[cfg(feature = "dev-tools")]
    MeasureSelect,
    /// `--dev-scenario <file.toml> [--dev-render-timeout <s>]`.
    #[cfg(feature = "dev-tools")]
    Scenario(crate::dev::scenario::ScenarioArgs),
    /// `test-device <command>`: the test input device's host side.
    #[cfg(feature = "dev-tools")]
    TestDevice(crate::dev::test_device::TestDevice),
}

/// `play`'s arguments.
#[derive(Debug)]
pub struct Play {
    pub chart: PathBuf,
    /// How the session's input is received: the devices, autoplay
    /// (`--auto`), or an input log (`--dev-scripted-input`).
    pub input: crate::PlayInput,
    #[cfg(feature = "dev-tools")]
    pub dev: crate::dev::Options,
}

/// Song selection's arguments.
#[derive(Debug)]
pub struct Select {
    /// The devices, or autoplay (`--auto`).
    pub input: crate::PlayInput,
    #[cfg(feature = "dev-tools")]
    pub dev: crate::dev::SelectOptions,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Table {
    Import {
        header: PathBuf,
        data: Option<PathBuf>,
    },
    List,
    Remove(String),
}

/// `keys`' arguments.
#[derive(Debug)]
pub struct Keys {
    /// `--dev-scripted-keys <steps>`.
    #[cfg(feature = "dev-tools")]
    pub script: Option<crate::dev::KeyScript>,
}

/// A usage error: printed as is, exit 2.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum UsageError {
    /// An argument no command takes there.
    #[error("unknown argument: {0}")]
    Unknown(String),
    /// A usage line, a missing chart, a missing or bad option value.
    #[error("{0}")]
    Usage(String),
}

impl From<lexopt::Error> for UsageError {
    fn from(e: lexopt::Error) -> Self {
        use lexopt::Error as E;
        // Exhaustive on purpose: lexopt's `Error` is not `non_exhaustive`,
        // so a new variant fails the build instead of being mapped blindly.
        match e {
            E::UnexpectedOption(option) => Self::Unknown(option),
            E::UnexpectedArgument(value) => Self::Unknown(value.to_string_lossy().into_owned()),
            E::UnexpectedValue { option, value } => {
                Self::Unknown(format!("{option}={}", value.to_string_lossy()))
            }
            E::MissingValue {
                option: Some(option),
            } => Self::Usage(format!("{option} needs a value")),
            e @ (E::MissingValue { option: None }
            | E::ParsingFailed { .. }
            | E::NonUnicodeValue(_)
            | E::Custom(_)) => Self::Usage(e.to_string()),
        }
    }
}

/// Parses the arguments after the program name.
///
/// # Errors
///
/// The usage error, before anything has run.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, UsageError> {
    let mut p = Parser::from_args(args);
    let command = match p.next()? {
        None => Command::Select(select(&mut p, None)?),
        Some(Arg::Long(name)) if is_select_option(name) => {
            // The name borrows the parser, which the options need.
            let name = name.to_owned();
            Command::Select(select(&mut p, Some(name))?)
        }
        Some(Arg::Long("version")) => {
            end(&mut p)?;
            Command::Version
        }
        #[cfg(feature = "dev-tools")]
        Some(Arg::Long("dev-scenario")) => Command::Scenario(crate::dev::scenario::args(&mut p)?),
        #[cfg(feature = "dev-tools")]
        Some(Arg::Long("dev-tools-probe")) => {
            end(&mut p)?;
            Command::DevToolsProbe
        }
        Some(Arg::Value(v)) if v == "play" => Command::Play(play(&mut p)?),
        Some(Arg::Value(v)) if v == "keys" => Command::Keys(keys(&mut p)?),
        Some(Arg::Value(v)) if v == "table" => Command::Table(table(&mut p)?),
        #[cfg(feature = "dev-tools")]
        Some(Arg::Value(v)) if v == "measure" => crate::dev::measure_args(&mut p)?,
        #[cfg(feature = "dev-tools")]
        Some(Arg::Value(v)) if v == "test-device" => crate::dev::test_device::args(&mut p)?,
        Some(other) => return Err(other.unexpected().into()),
    };
    Ok(command)
}

/// Refuses any further argument.
pub(crate) fn end(p: &mut Parser) -> Result<(), UsageError> {
    match p.next()? {
        None => Ok(()),
        Some(extra) => Err(extra.unexpected().into()),
    }
}

/// Whether `--<name>` is an option of song selection: `--auto`, and the
/// development options but the commands of their own.
fn is_select_option(name: &str) -> bool {
    name == "auto"
        || (cfg!(feature = "dev-tools")
            && name.starts_with("dev-")
            && !matches!(name, "dev-tools-probe" | "dev-scenario"))
}

/// Song selection's options, from `first` (the long option already read,
/// without its dashes) on.
fn select(p: &mut Parser, first: Option<String>) -> Result<Select, UsageError> {
    let mut auto = false;
    #[cfg(feature = "dev-tools")]
    let mut options = crate::dev::SelectOptions::default();
    let mut pending = first;
    loop {
        let name = match pending.take() {
            Some(name) => name,
            None => match p.next()? {
                None => break,
                Some(Arg::Long(name)) => name.to_owned(),
                Some(other) => return Err(other.unexpected().into()),
            },
        };
        match name.as_str() {
            // A second `--auto` is unknown, as in `play`.
            "auto" if !auto => auto = true,
            #[cfg(feature = "dev-tools")]
            n if n.starts_with("dev-") => options.take(n, p)?,
            _ => return Err(UsageError::Unknown(format!("--{name}"))),
        }
    }
    #[cfg(feature = "dev-tools")]
    options.check(auto)?;
    Ok(Select {
        input: if auto {
            crate::PlayInput::Autoplay
        } else {
            crate::PlayInput::Devices
        },
        #[cfg(feature = "dev-tools")]
        dev: options,
    })
}

fn play(p: &mut Parser) -> Result<Play, UsageError> {
    let mut chart = None;
    let mut auto = false;
    #[cfg(feature = "dev-tools")]
    let mut options = crate::dev::Options::default();
    while let Some(arg) = p.next()? {
        match arg {
            Arg::Value(v) if chart.is_none() => chart = Some(PathBuf::from(v)),
            // A second `--auto` is unknown, as a second chart is.
            Arg::Long("auto") if !auto => auto = true,
            #[cfg(feature = "dev-tools")]
            Arg::Long(name) => {
                // The name borrows the parser, which the value needs.
                let name = name.to_owned();
                options.take(&name, p)?;
            }
            other => return Err(other.unexpected().into()),
        }
    }
    let Some(chart) = chart else {
        return Err(UsageError::Usage(format!(
            "play needs a chart file\n{USAGE}"
        )));
    };
    let input = if auto {
        crate::PlayInput::Autoplay
    } else {
        crate::PlayInput::Devices
    };
    // An input log replaces the devices, and refuses autoplay.
    #[cfg(feature = "dev-tools")]
    let input = options.play_input(input)?;
    Ok(Play {
        chart,
        input,
        #[cfg(feature = "dev-tools")]
        dev: options,
    })
}

fn table(p: &mut Parser) -> Result<Table, UsageError> {
    let usage = || {
        UsageError::Usage(format!(
            "table needs import, list or remove
{USAGE}"
        ))
    };
    let command = match p.next()? {
        Some(Arg::Value(v)) => v,
        Some(other) => return Err(other.unexpected().into()),
        None => return Err(usage()),
    };
    let table = match command.to_str() {
        Some("import") => {
            let mut header = None;
            let mut data = None;
            while let Some(arg) = p.next()? {
                match arg {
                    Arg::Value(v) if header.is_none() => header = Some(PathBuf::from(v)),
                    Arg::Long("data") if data.is_none() => data = Some(PathBuf::from(p.value()?)),
                    other => return Err(other.unexpected().into()),
                }
            }
            let Some(header) = header else {
                return Err(UsageError::Usage(format!(
                    "table import needs a header file
{USAGE}"
                )));
            };
            Table::Import { header, data }
        }
        Some("list") => {
            end(p)?;
            Table::List
        }
        Some("remove") => {
            let Some(Arg::Value(name)) = p.next()? else {
                return Err(UsageError::Usage(format!(
                    "table remove needs a table's name
{USAGE}"
                )));
            };
            end(p)?;
            Table::Remove(name.to_string_lossy().into_owned())
        }
        _ => return Err(UsageError::Unknown(command.to_string_lossy().into_owned())),
    };
    Ok(table)
}

fn keys(p: &mut Parser) -> Result<Keys, UsageError> {
    #[cfg(not(feature = "dev-tools"))]
    end(p)?;
    #[cfg(feature = "dev-tools")]
    let mut script = None;
    #[cfg(feature = "dev-tools")]
    while let Some(arg) = p.next()? {
        match arg {
            Arg::Long("dev-scripted-keys") => {
                let steps = p.value()?;
                script = Some(
                    crate::dev::KeyScript::parse(&steps.to_string_lossy())
                        .map_err(UsageError::Usage)?,
                );
            }
            other => return Err(other.unexpected().into()),
        }
    }
    Ok(Keys {
        #[cfg(feature = "dev-tools")]
        script,
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::{Command, USAGE, UsageError, parse};
    use crate::PlayInput;

    fn parsed(args: &[&str]) -> Result<Command, UsageError> {
        parse(args.iter().map(OsString::from))
    }

    fn unknown(arg: &str) -> UsageError {
        UsageError::Unknown(arg.to_owned())
    }

    #[test]
    fn table_commands_parse() {
        use super::Table;
        let table = |args: &[&str]| match parsed(args) {
            Ok(Command::Table(t)) => t,
            other => panic!("{args:?}: {other:?}"),
        };
        assert_eq!(
            table(&["table", "import", "h.json", "--data", "d.json"]),
            Table::Import {
                header: "h.json".into(),
                data: Some("d.json".into())
            }
        );
        assert_eq!(
            table(&["table", "import", "h.json"]),
            Table::Import {
                header: "h.json".into(),
                data: None
            }
        );
        assert_eq!(table(&["table", "list"]), Table::List);
        assert_eq!(
            table(&["table", "remove", "Table name"]),
            Table::Remove("Table name".to_owned())
        );
        for args in [
            &["table"][..],
            &["table", "import"],
            &["table", "import", "--data", "d.json"],
            &["table", "remove"],
        ] {
            assert!(
                matches!(parsed(args), Err(UsageError::Usage(_))),
                "{args:?}"
            );
        }
        assert_eq!(parsed(&["table", "fetch"]).unwrap_err(), unknown("fetch"));
        assert_eq!(parsed(&["table", "list", "x"]).unwrap_err(), unknown("x"));
        assert_eq!(
            parsed(&["table", "import", "h.json", "--data", "a", "--data", "b"]).unwrap_err(),
            unknown("--data")
        );
    }

    /// The chart `play` parsed to.
    #[track_caller]
    fn chart(args: &[&str]) -> super::Play {
        match parsed(args) {
            Ok(Command::Play(play)) => play,
            other => panic!("{args:?}: {other:?}"),
        }
    }

    #[test]
    fn a_flag_with_an_attached_value_is_named_whole() {
        assert_eq!(
            parsed(&["--version=1"]).unwrap_err(),
            unknown("--version=1")
        );
    }

    #[test]
    fn a_single_dash_starts_a_short_option() {
        assert_eq!(parsed(&["play", "-x"]).unwrap_err(), unknown("-x"));
        assert_eq!(
            parsed(&["play", "a.bms", "-xy"]).unwrap_err(),
            unknown("-x")
        );
        // A lone dash is still a value.
        assert_eq!(chart(&["play", "-"]).chart, Path::new("-"));
    }

    #[test]
    fn a_double_dash_ends_the_options() {
        assert_eq!(chart(&["play", "--", "-x.bms"]).chart, Path::new("-x.bms"));
        // A lone `--` is no argument at all: song selection.
        assert!(matches!(parsed(&["--"]), Ok(Command::Select(_))));
        assert_eq!(
            parsed(&["play", "--"]).unwrap_err(),
            UsageError::Usage(format!("play needs a chart file\n{USAGE}"))
        );
    }

    /// No arguments open song selection with the devices, `--auto` alone
    /// with autoplay; anything else there is unknown and exits 2.
    #[test]
    fn no_arguments_parse_to_song_selection() {
        let input = |args: &[&str]| match parsed(args) {
            Ok(Command::Select(s)) => s.input,
            other => panic!("{args:?}: {other:?}"),
        };
        assert!(matches!(input(&[]), PlayInput::Devices));
        assert!(matches!(input(&["--auto"]), PlayInput::Autoplay));
        assert_eq!(
            parsed(&["--auto", "--auto"]).unwrap_err(),
            unknown("--auto")
        );
        assert_eq!(parsed(&["--auto", "a.bms"]).unwrap_err(), unknown("a.bms"));
        assert_eq!(parsed(&["--auto=1"]).unwrap_err(), unknown("--auto=1"));
        assert_eq!(parsed(&["--x"]).unwrap_err(), unknown("--x"));
        assert_eq!(parsed(&["--auto", "-x"]).unwrap_err(), unknown("-x"));
    }

    /// Song selection's development options, and their refusals.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn selection_takes_its_development_options() {
        let select = |args: &[&str]| match parsed(args) {
            Ok(Command::Select(s)) => s,
            other => panic!("{args:?}: {other:?}"),
        };
        let s = select(&[
            "--auto",
            "--dev-headless",
            "--dev-select",
            "pick=a.bms,enter,back,close",
            "--dev-rescan-ms=50",
            "--dev-frames",
            "d",
            "--dev-render-timeout",
            "90",
            "--dev-stop-timeout",
            "30",
            "--dev-speculative-permits",
            "2",
        ]);
        assert!(s.dev.headless);
        assert_eq!(s.dev.rescan_ms, Some(50));
        assert_eq!(s.dev.frames.as_deref(), Some(Path::new("d")));
        assert_eq!(
            s.dev.render_timeout,
            Some(std::time::Duration::from_secs(90))
        );
        assert_eq!(s.dev.stop_timeout, Some(std::time::Duration::from_secs(30)));
        assert_eq!(s.dev.speculative_permits, Some(2));
        assert_eq!(s.dev.window, None);
        assert_eq!(
            s.dev.script,
            Some(crate::dev::SelectScript::parse("pick=a.bms,enter,back,close").unwrap())
        );
        assert_eq!(
            select(&["--dev-window", "1920x1080"]).dev.window,
            Some((1920, 1080))
        );
        assert_eq!(
            parsed(&["--dev-window", "1920"]).unwrap_err(),
            UsageError::Usage("--dev-window takes <W>x<H>".to_owned())
        );
        // A missing value, a negative side, a zero side and a side past
        // the largest a target takes are refused, naming the flag or the
        // bound.
        assert_eq!(
            parsed(&["--dev-window"]).unwrap_err(),
            UsageError::Usage("--dev-window needs a value".to_owned())
        );
        let side =
            |v: &str| UsageError::Usage(format!("a size of {v}: each side must be 1 to 8192"));
        for v in ["-1x1080", "1920x-1", "0x1080", "8193x1080", "1920x8193"] {
            assert_eq!(parsed(&["--dev-window", v]).unwrap_err(), side(v), "{v}");
        }
        assert_eq!(
            select(&["--dev-window", "8192x8192"]).dev.window,
            Some((8192, 8192))
        );
        // The skin's frozen clock: off unless asked for.
        assert!(!select(&["--dev-window", "1920x1080"]).dev.freeze_skin_clock);
        assert!(select(&["--dev-freeze-skin-clock"]).dev.freeze_skin_clock);
        // A windowed run's raw transition record: a file, with a window.
        assert_eq!(select(&[]).dev.transitions, None);
        assert_eq!(
            select(&["--dev-transitions", "run.txt"]).dev.transitions,
            Some(std::path::PathBuf::from("run.txt"))
        );
        assert_eq!(
            parsed(&["--dev-transitions", "run.txt", "--dev-frames", "f"]).unwrap_err(),
            UsageError::Usage("--dev-transitions needs a window and no --dev-frames".to_owned())
        );
        // The uploader's slice pinned: a positive count of microseconds.
        assert_eq!(select(&[]).dev.upload_slice_us, None);
        assert_eq!(
            select(&["--dev-upload-slice-us", "4000"])
                .dev
                .upload_slice_us,
            Some(4_000)
        );
        for v in ["0", "4ms"] {
            assert_eq!(
                parsed(&["--dev-upload-slice-us", v]).unwrap_err(),
                UsageError::Usage("--dev-upload-slice-us takes microseconds".to_owned()),
                "{v}"
            );
        }
        // The early request's send delayed: milliseconds.
        assert_eq!(select(&[]).dev.early_delay_ms, None);
        assert_eq!(
            select(&["--dev-early-delay", "3000"]).dev.early_delay_ms,
            Some(3_000)
        );
        assert_eq!(
            parsed(&["--dev-early-delay", "3s"]).unwrap_err(),
            UsageError::Usage("--dev-early-delay takes milliseconds".to_owned())
        );
        // The shot pipe: a pipe name, with a window to shoot.
        assert_eq!(
            select(&[
                "--dev-window",
                "1920x1080",
                "--dev-shot-pipe",
                r"\\.\pipe\t-1"
            ])
            .dev
            .shot_pipe
            .as_deref(),
            Some(r"\\.\pipe\t-1")
        );
        assert_eq!(
            parsed(&["--dev-shot-pipe", r"\\.\pipe\t-1"]).unwrap_err(),
            UsageError::Usage("--dev-shot-pipe needs --dev-window".to_owned())
        );
        assert_eq!(
            parsed(&["--dev-window", "1920x1080", "--dev-shot-pipe", r"C:\t"]).unwrap_err(),
            UsageError::Usage(r"--dev-shot-pipe takes a pipe name, \\.\pipe\<name>".to_owned())
        );
        assert_eq!(
            parsed(&[
                "--auto",
                "--dev-headless",
                "--dev-select",
                "close",
                "--dev-window",
                "1920x1080"
            ])
            .unwrap_err(),
            UsageError::Usage("--dev-window cannot be used with --dev-headless".to_owned())
        );
        let headless = UsageError::Usage("--dev-headless needs --auto and --dev-select".to_owned());
        assert_eq!(parsed(&["--dev-headless"]).unwrap_err(), headless);
        assert_eq!(
            parsed(&["--dev-headless", "--dev-select", "close"]).unwrap_err(),
            headless
        );
        assert!(matches!(
            parsed(&["--dev-select", "jump"]),
            Err(UsageError::Usage(_))
        ));
        assert_eq!(
            parsed(&["--dev-nothing"]).unwrap_err(),
            unknown("--dev-nothing")
        );
    }

    #[test]
    fn an_unknown_option_with_a_value_is_named_without_it() {
        assert_eq!(parsed(&["play", "--x=v"]).unwrap_err(), unknown("--x"));
    }

    #[test]
    fn a_malformed_argument_is_named_lossily() {
        use std::os::windows::ffi::OsStringExt as _;
        let bad = OsString::from_wide(&[u16::from(b'a'), 0xD800]);
        let args = ["play".into(), "a.bms".into(), bad];
        assert_eq!(parse(args).unwrap_err(), unknown("a\u{FFFD}"));
    }

    /// `--auto` is a production option of `play`, before or after the
    /// chart; a second one is unknown, as a second chart is.
    #[test]
    fn auto_chooses_autoplay_once() {
        for args in [["play", "--auto", "a.bms"], ["play", "a.bms", "--auto"]] {
            let play = chart(&args);
            assert_eq!(play.chart, Path::new("a.bms"));
            assert!(matches!(play.input, PlayInput::Autoplay), "{args:?}");
        }
        assert!(matches!(
            chart(&["play", "a.bms"]).input,
            PlayInput::Devices
        ));
        assert_eq!(
            parsed(&["play", "--auto", "--auto", "a.bms"]).unwrap_err(),
            unknown("--auto")
        );
        assert_eq!(
            parsed(&["play", "--auto", "a.bms", "--auto"]).unwrap_err(),
            unknown("--auto")
        );
        // Before a command, `--auto` is selection's: `play` is unknown there.
        assert_eq!(parsed(&["--auto", "play"]).unwrap_err(), unknown("play"));
        assert_eq!(
            parsed(&["play", "--auto=1", "a.bms"]).unwrap_err(),
            unknown("--auto=1")
        );
        assert_eq!(
            parsed(&["play", "--auto"]).unwrap_err(),
            UsageError::Usage(format!("play needs a chart file\n{USAGE}"))
        );
    }

    /// Autoplay, an input log and the perfect measurement are three ways to
    /// receive input: any two are refused together, in either order;
    /// `--dev-headless` is for generated input alone.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn autoplay_refuses_an_input_log_and_takes_headless() {
        let both =
            UsageError::Usage("--auto and --dev-scripted-input cannot be used together".to_owned());
        let perfect = UsageError::Usage(
            "--dev-perfect cannot be used with --auto or --dev-scripted-input".to_owned(),
        );
        let headless = UsageError::Usage("--dev-headless needs --auto or --dev-perfect".to_owned());
        for (args, refusal) in [
            (&["play", "--auto", "a.bms", "--dev-perfect"][..], &perfect),
            (&["play", "a.bms", "--dev-perfect", "--auto"], &perfect),
            (
                &[
                    "play",
                    "a.bms",
                    "--dev-perfect",
                    "--dev-scripted-input",
                    "l",
                ],
                &perfect,
            ),
            (
                &["play", "--auto", "a.bms", "--dev-scripted-input", "l"][..],
                &both,
            ),
            (
                &["play", "a.bms", "--dev-scripted-input", "l", "--auto"],
                &both,
            ),
            (&["play", "a.bms", "--dev-headless"], &headless),
            (
                &[
                    "play",
                    "a.bms",
                    "--dev-scripted-input",
                    "l",
                    "--dev-headless",
                ],
                &headless,
            ),
        ] {
            assert_eq!(&parsed(args).unwrap_err(), refusal, "{args:?}");
        }
        let play = chart(&["play", "--auto", "a.bms", "--dev-headless"]);
        assert!(matches!(play.input, PlayInput::Autoplay));
        assert!(play.dev.headless);
        let play = chart(&["play", "a.bms", "--dev-scripted-input", "l"]);
        assert!(matches!(play.input, PlayInput::Script(ref s) if s.log == Path::new("l")));
        let play = chart(&["play", "--dev-perfect", "a.bms", "--dev-headless"]);
        assert!(matches!(play.input, PlayInput::Perfect));
        assert!(play.dev.headless);
        assert!(matches!(
            chart(&["play", "a.bms", "--dev-perfect"]).input,
            PlayInput::Perfect
        ));
    }

    /// `measure play` takes one chart and `--perfect`, in either order,
    /// once each.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn measure_play_takes_perfect() {
        for (args, want) in [
            (&["measure", "play", "a.bms"][..], false),
            (&["measure", "play", "--perfect", "a.bms"], true),
            (&["measure", "play", "a.bms", "--perfect"], true),
        ] {
            match parsed(args).unwrap() {
                Command::Measure { chart, perfect } => {
                    assert_eq!((chart.as_path(), perfect), (Path::new("a.bms"), want));
                }
                other => panic!("{other:?}"),
            }
        }
        for (args, refusal) in [
            (
                &["measure", "play", "--perfect", "a.bms", "--perfect"][..],
                unknown("--perfect"),
            ),
            (&["measure", "play", "a.bms", "b.bms"], unknown("b.bms")),
            (&["measure", "play", "a.bms", "--auto"], unknown("--auto")),
            (
                &["measure", "play", "--perfect"],
                UsageError::Usage(
                    "measure play needs a chart file\n\
                     usage: tapestry measure play [--perfect] <chart.bms>"
                        .to_owned(),
                ),
            ),
        ] {
            assert_eq!(parsed(args).unwrap_err(), refusal, "{args:?}");
        }
    }

    /// A production build does not know `--dev-headless`, with `--auto`
    /// or without.
    #[cfg(not(feature = "dev-tools"))]
    #[test]
    fn headless_is_unknown_in_production() {
        assert_eq!(
            parsed(&["play", "a.bms", "--auto", "--dev-headless"]).unwrap_err(),
            unknown("--dev-headless")
        );
    }

    /// A production build does not know the `test-device` command.
    #[cfg(not(feature = "dev-tools"))]
    #[test]
    fn a_production_build_refuses_test_device() {
        for args in [
            &["test-device", "devices"][..],
            &[
                "test-device",
                "flash",
                "a.uf2",
                "--build",
                "b",
                "--port",
                "L",
            ],
            &["test-device", "check", "sink", "runs/a"],
            &["test-device"],
        ] {
            assert_eq!(
                parsed(args).unwrap_err(),
                unknown("test-device"),
                "{args:?}"
            );
        }
    }

    /// `flash` and `bootsel` take the device's location; without it they
    /// are a usage error.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn flash_and_bootsel_need_a_location() {
        use crate::dev::test_device::TestDevice;
        let location = "PCIROOT(0)#PCI(1400)#USBROOT(0)#USB(3)";
        let usage = |args: &[&str]| match parsed(args) {
            Err(UsageError::Usage(u)) => u,
            other => panic!("{args:?}: {other:?}"),
        };
        assert!(
            usage(&["test-device", "flash", "a.uf2", "--build", "b"]).contains("--port <location>")
        );
        assert!(usage(&["test-device", "bootsel"]).contains("--port <location>"));
        let Ok(Command::TestDevice(TestDevice::Flash { uf2, build, port })) = parsed(&[
            "test-device",
            "flash",
            "a.uf2",
            "--build",
            "b",
            "--port",
            location,
        ]) else {
            panic!("no flash");
        };
        assert_eq!(
            (uf2, build.as_str(), port.as_str()),
            (Path::new("a.uf2").to_owned(), "b", location)
        );
        let Ok(Command::TestDevice(TestDevice::Bootsel { port })) =
            parsed(&["test-device", "bootsel", "--port", location])
        else {
            panic!("no bootsel");
        };
        assert_eq!(port, location);
    }

    /// A production build does not know `--dev-scenario`.
    #[cfg(not(feature = "dev-tools"))]
    #[test]
    fn scenario_is_unknown_in_production() {
        assert_eq!(
            parsed(&["--dev-scenario", "x.toml"]).unwrap_err(),
            unknown("--dev-scenario")
        );
    }

    /// `--dev-scenario` takes a file and, once, the render bound; it is no
    /// option of selection, and nothing else follows it.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn scenario_takes_a_file_and_a_render_bound() {
        let Command::Scenario(s) =
            parsed(&["--dev-scenario", "x.toml", "--dev-render-timeout", "9"]).unwrap()
        else {
            panic!("not a scenario");
        };
        assert_eq!(s.file, Path::new("x.toml"));
        assert_eq!(s.render_timeout, Some(std::time::Duration::from_secs(9)));
        for (args, refusal) in [
            (
                &["--dev-scenario", "x.toml", "--auto"][..],
                unknown("--auto"),
            ),
            (
                &[
                    "--dev-scenario",
                    "x.toml",
                    "--dev-render-timeout",
                    "9",
                    "--dev-render-timeout",
                    "9",
                ],
                unknown("--dev-render-timeout"),
            ),
            (&["--dev-scenario", "x.toml", "y.toml"], unknown("y.toml")),
            (
                &["--auto", "--dev-scenario", "x.toml"],
                unknown("--dev-scenario"),
            ),
            (
                &["--dev-scenario"],
                UsageError::Usage("--dev-scenario needs a value".to_owned()),
            ),
        ] {
            assert_eq!(parsed(args).unwrap_err(), refusal, "{args:?}");
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_development_value_may_be_attached_or_negative() {
        let play = chart(&["play", "a.bms", "--dev-adjust-at=5"]);
        assert_eq!(play.dev.adjust_at_ms, 5);
        let play = chart(&["play", "a.bms", "--dev-adjust-at", "-5"]);
        assert_eq!(play.dev.adjust_at_ms, -5);
    }

    /// Each development flag and path lands in its own option.
    #[cfg(feature = "dev-tools")]
    #[test]
    fn development_flags_and_paths_are_taken() {
        let play = chart(&[
            "play",
            "a.bms",
            "--dev-overlay",
            "--dev-auto-retry",
            "--dev-frames",
            "d",
            "--dev-scripted-input",
            "l",
            "--dev-render-timeout",
            "90",
        ]);
        assert_eq!(play.chart, Path::new("a.bms"));
        assert!(play.dev.overlay);
        assert!(play.dev.auto_retry);
        assert_eq!(play.dev.frames.as_deref(), Some(Path::new("d")));
        assert_eq!(play.dev.scripted_input.as_deref(), Some(Path::new("l")));
        assert_eq!(
            play.dev.render_timeout,
            Some(std::time::Duration::from_secs(90))
        );
    }
}
