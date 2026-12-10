//! Repository checks and helpers. Run as `cargo xtask <command>`.
//!
//! Exit codes: 0 success, 1 check failed, 2 usage or environment error.

mod alloc_tests;
mod arch;
mod banned_words;
mod binary;
mod contract;
mod demo;
mod ffmpeg;
mod fidelity;
#[cfg(test)]
mod fixture;
mod fmt;
// Lint fixtures under the workspace lints: `cargo xtask check-lints`.
#[cfg(tapestry_lint_fixtures)]
#[path = "../lint-fixtures/mod.rs"]
mod lint_fixtures;
mod lints;
mod media;
mod portable;
mod privacy;
mod queue_writes;
mod test_device;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context as _;
use cargo_metadata::{Metadata, MetadataCommand};

const USAGE: &str = "\
usage: cargo xtask <command>

commands:
  check-arch                              check the architecture rules (R1-R6, the privacy harness)
  check-lints                             check that the lints enforcing the design
                                          rules are configured and fire on their fixtures
  check-alloc-tests                       check that every allocation test runs in a
                                          release step of CI and that CI's dev-tools
                                          test parts agree with the `windows` job
  check-contract [--update]               check that the design.md contract clauses cite
                                          headings and tests that exist, the threat IDs,
                                          the Covers: tags and the Verification table;
                                          --update rewrites that table first
  check-fidelity [--update|--init]        check docs/fidelity.toml against the Source:
                                          tags, and the source-fidelity lint hits
                                          against xtask/fidelity-baseline.txt;
                                          --update lowers the baseline, --init
                                          writes an absent one
  check-fmt                               run `cargo fmt --check` on each workspace
                                          package and on the crates outside it
                                          (fuzz, the test device firmware)
  banned-words (--staged|--all) [--list <path>]
                                          check paths and contents in the index for
                                          terms in banned-words.txt
  portable <cargo-command> [args...]      run cargo on every non-Windows-only package
  demo-chart <dir>                        write a self-made two-minute chart and its
                                          generated sounds into <dir>
  test-device build [--features <list>] [--picotool]
                                          build the test device's firmware and write
                                          its UF2 under <target dir>/test-device;
                                          --picotool checks it with picotool
  check-binary (--absent|--present) <text> <file>
                                          check whether a file contains <text>
  ffmpeg build [--expect <file>]
                                          build ffmpeg.toml's FFmpeg in the flake's
                                          `ffmpeg` shell (Linux), check its imports,
                                          compare or record its hashes and pack the
                                          release assets under target/ffmpeg-build
  ffmpeg fetch                            unpack ffmpeg.toml's pinned release into
                                          target/ffmpeg after checking its sha256
  ffmpeg check-exes <dir>                 check the imports of the worker's and the
                                          game's executables in a profile directory
  media fixtures [--record]               remake the committed video clips in the
                                          flake's `ffmpeg` shell and check them
                                          against their hashes; --record commits
                                          them and rewrites the hashes";

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(command) = args.next() else {
        return usage_error("missing command");
    };
    let rest: Vec<OsString> = args.collect();
    match command.to_str() {
        Some("check-arch") if rest.is_empty() => report(
            "check-arch",
            arch::run(&workspace_manifest(), &["--locked"]).and_then(|mut d| {
                let root = workspace_manifest();
                let root = root.parent().context("the manifest has no folder")?;
                d.extend(privacy::run(root)?);
                Ok(d)
            }),
        ),
        Some("check-lints") if rest.is_empty() => {
            report("check-lints", lints::run(&workspace_manifest()))
        }
        Some("check-alloc-tests") if rest.is_empty() => {
            report("check-alloc-tests", alloc_tests::run(&workspace_manifest()))
        }
        Some("check-contract") if rest.is_empty() => report(
            "check-contract",
            contract::run(&workspace_manifest(), false),
        ),
        Some("check-contract") if rest == ["--update"] => {
            report("check-contract", contract::run(&workspace_manifest(), true))
        }
        Some("check-fidelity") => {
            let mode = match &rest[..] {
                [] => fidelity::Mode::Check,
                [a] if a == "--update" => fidelity::Mode::Update,
                [a] if a == "--init" => fidelity::Mode::Init,
                _ => return usage_error("check-fidelity takes --update or --init"),
            };
            report("check-fidelity", fidelity::run(&workspace_manifest(), mode))
        }
        Some("check-fmt") if rest.is_empty() => {
            fmt::main(&workspace_manifest(), |line| eprintln!("{line}"))
        }
        Some("banned-words") => banned_words::run(&rest),
        Some("portable") => portable::run(&workspace_manifest(), &rest),
        Some("check-binary") => binary::run(&rest),
        Some("test-device") => {
            let manifest = workspace_manifest();
            let Some(root) = manifest.parent() else {
                return usage_error("the manifest has no folder");
            };
            test_device::run(root, &rest)
        }
        Some("ffmpeg") => {
            let manifest = workspace_manifest();
            let Some(root) = manifest.parent() else {
                return usage_error("the manifest has no folder");
            };
            ffmpeg::run(root, &rest)
        }
        Some("media") => {
            let manifest = workspace_manifest();
            let Some(root) = manifest.parent() else {
                return usage_error("the manifest has no folder");
            };
            media::run(root, &rest)
        }
        Some("demo-chart") => demo_chart(&rest),
        Some("-h" | "--help") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => usage_error(&format!("unknown command: {}", command.to_string_lossy())),
    }
}

fn report(name: &str, result: anyhow::Result<Vec<String>>) -> ExitCode {
    report_with(name, result, |line| eprintln!("{line}"))
}

/// [`report`], each line given to `line` instead of printed.
fn report_with(
    name: &str,
    result: anyhow::Result<Vec<String>>,
    mut line: impl FnMut(String),
) -> ExitCode {
    match result {
        Ok(diagnostics) if diagnostics.is_empty() => {
            line(format!("{name}: ok"));
            ExitCode::SUCCESS
        }
        Ok(diagnostics) => {
            for d in &diagnostics {
                line(format!("{name}: {d}"));
            }
            line(format!("{name}: {} violation(s)", diagnostics.len()));
            ExitCode::from(1)
        }
        Err(e) => {
            line(format!("{name}: error: {e:#}"));
            ExitCode::from(2)
        }
    }
}

/// The workspace root manifest, found from this crate's location.
fn workspace_manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("Cargo.toml")
}

/// The cargo that invoked us (`cargo xtask` sets `CARGO`), so the pinned
/// toolchain is used for nested commands.
fn cargo() -> OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

/// Runs `cmd` with [`cargo`], its errors normalized by [`metadata_error`].
fn metadata(cmd: &mut MetadataCommand) -> anyhow::Result<Metadata> {
    cmd.cargo_path(cargo())
        .exec()
        .map_err(metadata_error)
        .context("cargo metadata failed")
}

/// `e` as a chain that prints each cause once. The variants that wrap
/// another error also write it into their own text, so `{:#}` would print
/// it twice; they become their own text with the wrapped error as source.
fn metadata_error(e: cargo_metadata::Error) -> anyhow::Error {
    use cargo_metadata::Error;
    match e {
        Error::Io(e) => anyhow::Error::new(e).context("failed to start `cargo metadata`"),
        Error::Utf8(e) => {
            anyhow::Error::new(e).context("cannot convert the stdout of `cargo metadata`")
        }
        Error::ErrUtf8(e) => {
            anyhow::Error::new(e).context("cannot convert the stderr of `cargo metadata`")
        }
        Error::Json(e) => {
            anyhow::Error::new(e).context("failed to interpret `cargo metadata`'s json")
        }
        e @ (Error::CargoMetadata { .. } | Error::NoJson) => anyhow::Error::new(e),
    }
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("xtask: {message}\n\n{USAGE}");
    ExitCode::from(2)
}

/// `demo-chart <dir>`: writes the demo chart and prints its path.
fn demo_chart(rest: &[OsString]) -> ExitCode {
    let [dir] = rest else {
        return usage_error("demo-chart takes one directory");
    };
    match demo::write(&PathBuf::from(dir)) {
        Ok(path) => {
            println!("{}", path.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("demo-chart: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::metadata_error;

    #[test]
    fn metadata_io_error_prints_its_cause_once() {
        let io = io::Error::new(io::ErrorKind::NotFound, "no cargo here");
        let e = metadata_error(cargo_metadata::Error::Io(io)).context("cargo metadata failed");
        assert_eq!(
            format!("{e:#}"),
            "cargo metadata failed: failed to start `cargo metadata`: no cargo here"
        );
        assert_eq!(
            e.root_cause()
                .downcast_ref::<io::Error>()
                .map(io::Error::kind),
            Some(io::ErrorKind::NotFound)
        );
    }
}
