//! `cargo xtask check-arch`'s privacy harness (design.md "beatoraja Lua
//! Skins", Unreachable from play): `player` has no library target, so no
//! doctest of it runs, and an external crate cannot tell
//! `pub(in crate::screens)` from `pub(crate)`. The harness instead builds
//! a scratch workspace whose crates each hold the real
//! `crates/player/src/screens/` tree, by path, beside a sibling module that
//! plays a caller outside `screens`:
//!
//! - the passing case holds a `ScriptSlot` and passes it to
//!   `selection_visit`, and compiles;
//! - each failing case (opening the slot, opening the cell's handle,
//!   calling a restricted method) fails with its privacy error in the
//!   sibling;
//! - the harness checks itself: with the tree's `pub(in crate::screens)`
//!   widened to `pub(crate)`, every failing case compiles, so the negative
//!   cases tell the boundary from the weaker one.
//!
//! Every case is checked in one `cargo check --keep-going` run, in its own
//! target directory under the workspace's `target/`.
//!
//! The same harness holds `lua_replay`'s production tree
//! (`crates/skin-beatoraja/src/bin/lua_replay/production/`, design.md
//! "beatoraja Lua Skins", the reference executor) beside a sibling that
//! plays the reference: naming the opaque `ProductionRun` and calling its
//! public method compiles; reading its fields or naming the per-frame
//! trace fails with a privacy error; with `pub(in crate::production)`
//! widened to `pub(crate)`, every failing case compiles.
//!
//! It also holds the Lua analysis's charge token
//! (`crates/skin-beatoraja/src/lua/residual/paid.rs`, design.md "Loading
//! Limits") and the number text that takes it, beside stand-ins for the
//! analysis they charge: a token from `charge` pays for a number text;
//! building a token, or paying a number text with one not from `charge`,
//! fails with a privacy error; with the token's fields widened to
//! `pub(crate)`, both compile.
//!
//! It also holds skin-model's slot derivation (`crates/skin-model/src/slot/`)
//! with no widened variant: a slot named by its schema table compiles; a
//! name missing from the table, a hand-written number, or a constant
//! declared among or beside the derived slots fails.
//!
//! It also holds `skin-beatoraja`'s runtime import, with no widened
//! variant: importing a runtime with a frame budget compiles; leaving the
//! budget out fails with E0061.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, bail};
use cargo_metadata::Message;

/// The tree the harness holds, relative to the workspace root.
const SCREENS: &str = "crates/player/src/screens";
/// The visibility the tree's restricted items carry, and what the
/// self-check widens it to.
const RESTRICTED: &str = "pub(in crate::screens)";
const WIDENED: &str = "pub(crate)";

/// `lua_replay`'s source folder and its production tree, relative to the
/// workspace root, and the tree's restricted visibility.
const REPLAY: &str = "crates/skin-beatoraja/src/bin/lua_replay";
const PRODUCTION: &str = "crates/skin-beatoraja/src/bin/lua_replay/production";
const PRODUCTION_RESTRICTED: &str = "pub(in crate::production)";
/// The modules of `lua_replay` the production tree names, beside it.
const REPLAY_MODULES: [&str; 6] = [
    "hints",
    "inputs",
    "isolation",
    "observed",
    "report",
    "script",
];

/// The charge token's folder, its file, its fields' restricted
/// visibility, and the number text that takes it, relative to the
/// workspace root.
const PAID: &str = "crates/skin-beatoraja/src/lua/residual";
const PAID_FILE: &str = "paid.rs";
const PAID_RESTRICTED: &str = "pub(in crate::lua::residual::paid)";
const NUMBER_TEXT: &str = "crates/skin-beatoraja/src/lua/number_text.rs";

/// The charge token's cases: only `charge` makes a token, and a number
/// text needs one.
const PAID_CASES: &[Case] = &[
    (
        "pays_with_a_charge",
        "pub(crate) fn caller(an: &crate::lua::residual::Analysis) -> Option<String> {
            let paid = crate::lua::residual::charge(an, \"site\", 24).ok()?;
            crate::lua::number_text::number_text(paid, skin_model::present::Val::Int(1))
        }",
        None,
    ),
    (
        "builds_a_token",
        "pub(crate) fn caller() -> crate::lua::residual::Paid {
            crate::lua::residual::Paid { units: 24, site: \"site\" }
        }",
        Some("E0451"),
    ),
    (
        "pays_with_a_built_token",
        "pub(crate) fn caller() -> Option<String> {
            let paid = crate::lua::residual::Paid { units: 24, site: \"site\" };
            crate::lua::number_text::number_text(paid, skin_model::present::Val::Int(1))
        }",
        Some("E0451"),
    ),
];

/// skin-model's slot derivation, relative to the workspace root.
const SLOT: &str = "crates/skin-model/src/slot";

/// One case: its name, the sibling's code, and the error code it must
/// fail with, or the message's start for an error without a code
/// (`None`: it compiles).
type Case = (&'static str, &'static str, Option<&'static str>);

/// The production tree's cases: the reference may name the handle and
/// call its public method, never read what production did.
const REPLAY_CASES: &[Case] = &[
    (
        "names_the_run",
        "pub(crate) fn caller(
            run: &crate::production::ProductionRun,
            other: &skin_beatoraja::lua::replay::Recorded,
        ) -> bool {
            run.same_import(other, \"\")
        }",
        None,
    ),
    (
        "reads_the_frames",
        "pub(crate) fn caller(run: &crate::production::ProductionRun) -> usize {
            run.frames.len()
        }",
        Some("E0616"),
    ),
    (
        "reads_the_records",
        "pub(crate) fn caller(run: &crate::production::ProductionRun) -> usize {
            run.recorded.occurrences.len()
        }",
        Some("E0616"),
    ),
    (
        "names_the_trace",
        "pub(crate) fn caller(f: &crate::production::FrameTrace) -> usize {
            f.events.len()
        }",
        Some("E0603"),
    ),
];

const CASES: &[Case] = &[
    (
        "holds_a_slot",
        "pub(crate) fn caller(
            slot: &mut crate::screens::ScriptSlot,
            skin: &skin_model::Skin,
            sel: &mut skin_model::Selection,
            timers: &skin_model::SelectionTimers,
            app: &skin_model::AppReadouts,
        ) {
            let _ = crate::screens::selection_visit(slot, skin, sel, bms_model::TimeUs(0), timers, app);
        }",
        None,
    ),
    (
        "opens_the_slot",
        "pub(crate) fn caller(slot: &crate::screens::ScriptSlot) {
            let _ = &slot.0;
        }",
        Some("E0616"),
    ),
    (
        "opens_the_cell",
        "pub(crate) fn caller(scripts: &crate::screens::Scripts) {
            let _ = &scripts.0;
        }",
        Some("E0616"),
    ),
    (
        "calls_a_restricted_method",
        "pub(crate) fn caller(slot: &mut crate::screens::ScriptSlot) {
            let _ = slot.running();
        }",
        Some("E0624"),
    ),
];

/// Runs the harness for the workspace at `root`; one diagnostic per broken
/// expectation.
pub fn run(root: &Path) -> anyhow::Result<Vec<String>> {
    let mut d = run_tree(root, &screens_tree(root))?;
    d.extend(run_tree(root, &replay_tree(root))?);
    d.extend(run_tree(root, &paid_tree(root))?);
    d.extend(run_tree(root, &slot_tree(root))?);
    d.extend(run_tree(root, &budget_tree(root))?);
    Ok(d)
}

/// One tree the harness holds.
struct Tree {
    /// The scratch workspace's folder name under `target/`.
    scratch: &'static str,
    /// The tree, relative to the workspace root.
    dir: &'static str,
    /// The file the tree must hold.
    entry: &'static str,
    /// `None`: the tree has no widened variant.
    restricted: Option<&'static str>,
    /// The case crate's `lib.rs` for a tree at a path.
    lib: fn(&Path, &Path) -> String,
    /// The crates a case depends on, each with its features.
    deps: &'static [(&'static str, &'static str)],
    cases: &'static [Case],
}

fn screens_tree(_root: &Path) -> Tree {
    Tree {
        scratch: "privacy-harness",
        dir: SCREENS,
        entry: "mod.rs",
        restricted: Some(RESTRICTED),
        lib: |_, tree| {
            format!(
                "#![allow(warnings)]\n#[path = \"{}\"]\nmod screens;\nmod sibling;\n",
                slashes(&tree.join("mod.rs"))
            )
        },
        deps: &[
            ("bms-model", ""),
            ("skin-beatoraja", ""),
            ("skin-model", ""),
        ],
        cases: CASES,
    }
}

fn replay_tree(_root: &Path) -> Tree {
    Tree {
        scratch: "privacy-harness-replay",
        dir: PRODUCTION,
        entry: "mod.rs",
        restricted: Some(PRODUCTION_RESTRICTED),
        lib: |root, tree| {
            let mut lib = String::from("#![allow(warnings)]\n");
            for m in REPLAY_MODULES {
                lib.push_str(&format!(
                    "#[path = \"{}\"]\nmod {m};\n",
                    slashes(&root.join(REPLAY).join(format!("{m}.rs")))
                ));
            }
            lib.push_str(&format!(
                "#[path = \"{}\"]\nmod production;\nmod sibling;\n",
                slashes(&tree.join("mod.rs"))
            ));
            lib
        },
        deps: &[
            ("bms-model", ""),
            ("eval", ""),
            ("game", ""),
            ("rules", ""),
            ("skin-beatoraja", "dev-tools"),
            ("skin-model", "dev-tools"),
        ],
        cases: REPLAY_CASES,
    }
}

fn paid_tree(_root: &Path) -> Tree {
    Tree {
        scratch: "privacy-harness-paid",
        dir: PAID,
        entry: PAID_FILE,
        restricted: Some(PAID_RESTRICTED),
        lib: |root, tree| {
            format!(
                "#![allow(warnings)]\n\
                 mod lua {{\n\
                 pub(crate) mod residual {{\n\
                 pub(crate) struct Analysis;\n\
                 impl Analysis {{\n\
                 pub(crate) fn charge(&self, _: u64) -> Result<(), ()> {{ Ok(()) }}\n\
                 }}\n\
                 pub(crate) type R<T> = Result<T, ()>;\n\
                 pub(crate) fn stop(_: ()) {{}}\n\
                 pub(crate) fn did(_: &'static str) {{}}\n\
                 pub(crate) fn units(n: usize) -> u64 {{ n as u64 }}\n\
                 #[path = \"{}\"]\n\
                 mod paid;\n\
                 pub(crate) use paid::{{Paid, Text, charge}};\n\
                 }}\n\
                 #[path = \"{}\"]\n\
                 pub(crate) mod number_text;\n\
                 }}\n\
                 mod sibling;\n",
                slashes(&tree.join(PAID_FILE)),
                slashes(&root.join(NUMBER_TEXT))
            )
        },
        deps: &[("skin-model", "")],
        cases: PAID_CASES,
    }
}

/// The skin-model slot derivation's cases: a slot comes from its schema
/// table by name; a name missing from the table, a hand-written number, or
/// a constant declared among or beside the derived slots does not build.
const SLOT_CASES: &[Case] = &[
    (
        "derives_a_slot",
        "crate::slot::slots! {
            pub mod field(skin_model::PLAY.fields) {
                REPLAY = \"replay\",
            }
        }
        const _: () = assert!(field::REPLAY as usize + 1 == field::COUNT);",
        None,
    ),
    (
        "names_a_missing_entry",
        "pub const MISSING: u16 = crate::slot::field(skin_model::PLAY.fields, \"no.such.field\");",
        Some("E0080"),
    ),
    (
        "writes_a_number",
        "crate::slot::slots! {
            pub mod field(skin_model::PLAY.fields) {
                COMBO = 0,
            }
        }",
        Some("E0308"),
    ),
    (
        "declares_a_number_among_the_slots",
        "crate::slot::slots! {
            pub mod field(skin_model::PLAY.fields) {
                REPLAY = \"replay\",
            }
            pub const COMBO: u16 = 7;
        }",
        Some("no rules expected"),
    ),
    (
        "declares_a_number_beside_the_slots",
        "crate::slot::slots! {
            pub mod field(skin_model::PLAY.fields) {
                REPLAY = \"replay\",
            }
        }
        pub mod field {
            pub const COMBO: u16 = 7;
        }",
        Some("E0428"),
    ),
];

fn slot_tree(_root: &Path) -> Tree {
    Tree {
        scratch: "privacy-harness-slot",
        dir: SLOT,
        entry: "mod.rs",
        restricted: None,
        lib: |_, tree| {
            format!(
                "#![allow(warnings)]\nuse skin_model::{{Field, TimerDef}};\n#[path = \"{}\"]\nmod slot;\nmod sibling;\n",
                slashes(&tree.join("mod.rs"))
            )
        },
        deps: &[("skin-model", "")],
        cases: SLOT_CASES,
    }
}

const RUNTIME: &str = "crates/skin-beatoraja/src/lua";

const BUDGET_CASES: &[Case] = &[
    (
        "imports_with_a_budget",
        "use skin_beatoraja::lua::runtime::FrameBudget;
        pub(crate) fn caller(
            h: &skin_beatoraja::LuaHeader,
            c: &skin_beatoraja::Config,
            f: &skin_beatoraja::ImportFacts,
            x: &skin_beatoraja::Cancel,
        ) {
            let _ = h.import_runtime(c, f, x, FrameBudget::Unlimited);
            let _ = h.import_runtime_reading(
                c,
                f,
                x,
                FrameBudget::Wall(skin_beatoraja::lua::limits::RUNTIME_FRAME_TIME),
            );
        }",
        None,
    ),
    (
        "imports_without_a_budget",
        "pub(crate) fn caller(
            h: &skin_beatoraja::LuaHeader,
            c: &skin_beatoraja::Config,
            f: &skin_beatoraja::ImportFacts,
            x: &skin_beatoraja::Cancel,
        ) {
            let _ = h.import_runtime(c, f, x);
        }",
        Some("E0061"),
    ),
    (
        "imports_reading_without_a_budget",
        "pub(crate) fn caller(
            h: &skin_beatoraja::LuaHeader,
            c: &skin_beatoraja::Config,
            f: &skin_beatoraja::ImportFacts,
            x: &skin_beatoraja::Cancel,
        ) {
            let _ = h.import_runtime_reading(c, f, x);
        }",
        Some("E0061"),
    ),
];

fn budget_tree(_root: &Path) -> Tree {
    Tree {
        scratch: "privacy-harness-budget",
        dir: RUNTIME,
        entry: "runtime.rs",
        restricted: None,
        lib: |_, _| "#![allow(warnings)]\nmod sibling;\n".to_owned(),
        deps: &[("skin-beatoraja", "")],
        cases: BUDGET_CASES,
    }
}

/// The harness over `t`: its real and widened trees, every case.
fn run_tree(root: &Path, t: &Tree) -> anyhow::Result<Vec<String>> {
    let scratch = root.join("target").join(t.scratch);
    let real = root.join(t.dir);
    if !real.join(t.entry).is_file() {
        bail!("{}/{} not found", t.dir, t.entry);
    }
    let widened = scratch.join("widened");
    if widened.exists() {
        fs::remove_dir_all(&widened).context("clearing the widened tree")?;
    }
    let mut variants = vec![(&real, "real", false)];
    if let Some(restricted) = t.restricted {
        copy_widened(&real, &widened, restricted)?;
        variants.push((&widened, "widened", true));
    }
    let mut members = Vec::new();
    for &(tree, variant, _) in &variants {
        for (case, code, _) in t.cases {
            let name = format!("{variant}-{case}").replace('_', "-");
            write_case(root, &scratch.join(&name), &name, t, tree, code)?;
            members.push(name);
        }
    }
    let quoted: Vec<String> = members.iter().map(|m| format!("\"{m}\"")).collect();
    fs::write(
        scratch.join("Cargo.toml"),
        format!(
            "[workspace]\nresolver = \"3\"\nmembers = [{}]\n",
            quoted.join(", ")
        ),
    )?;
    fs::copy(root.join("Cargo.lock"), scratch.join("Cargo.lock")).context("copying Cargo.lock")?;
    let errors = check(&scratch)?;
    let mut diagnostics = Vec::new();
    for &(_, variant, widened) in &variants {
        for (case, _, expected) in t.cases {
            let name = format!("{variant}-{case}").replace('_', "-");
            let got = errors.get(&name).cloned().unwrap_or_default();
            let expected = if widened { None } else { *expected };
            match expected {
                None if !got.is_empty() => diagnostics.push(format!(
                    "privacy harness: `{case}` ({variant}) should compile, but: {}",
                    got.join("; ")
                )),
                Some(code) if !got.iter().any(|e| e.starts_with(code)) => {
                    diagnostics.push(format!(
                        "privacy harness: `{case}` ({variant}) should fail with {code} in its \
                         sibling, but got: {}",
                        if got.is_empty() {
                            "no error".to_owned()
                        } else {
                            got.join("; ")
                        }
                    ));
                }
                _ => {}
            }
        }
    }
    // A widened tree whose failing cases still fail means the negative
    // expectations do not tell the boundary from `pub(crate)`.
    Ok(diagnostics)
}

/// Copies the tree at `from` to `to`, its `restricted` items widened.
fn copy_widened(from: &Path, to: &Path, restricted: &str) -> anyhow::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let dest = to.join(entry.file_name());
        if path.is_dir() {
            copy_widened(&path, &dest, restricted)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = fs::read_to_string(&path)?;
            fs::write(&dest, text.replace(restricted, WIDENED))?;
        }
    }
    Ok(())
}

/// Writes case crate `name` in `dir`: the tree at `tree` as `t` holds it,
/// beside `sibling` holding `code`.
fn write_case(
    root: &Path,
    dir: &Path,
    name: &str,
    t: &Tree,
    tree: &Path,
    code: &str,
) -> anyhow::Result<()> {
    let src = dir.join("src");
    fs::create_dir_all(&src)?;
    let deps: String = t
        .deps
        .iter()
        .map(|(c, features)| {
            let features = if features.is_empty() {
                String::new()
            } else {
                format!(", features = [\"{features}\"]")
            };
            format!(
                "{c} = {{ path = \"{}\"{features} }}\n",
                slashes(&root.join("crates").join(c))
            )
        })
        .collect();
    fs::write(
        dir.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n\
             [dependencies]\n{deps}",
        ),
    )?;
    fs::write(src.join("lib.rs"), (t.lib)(root, tree))?;
    fs::write(src.join("sibling.rs"), format!("{code}\n"))?;
    Ok(())
}

fn slashes(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Checks every case crate of the scratch workspace at `scratch`: per
/// package, the error codes (with their messages) reported in its
/// sibling module.
fn check(scratch: &Path) -> anyhow::Result<BTreeMap<String, Vec<String>>> {
    let target: PathBuf = scratch.join("target");
    let output = Command::new(crate::cargo())
        .arg("check")
        .arg("--manifest-path")
        .arg(scratch.join("Cargo.toml"))
        .args(["--workspace", "--keep-going", "--message-format=json"])
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .context("failed to run cargo check")?;
    let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut finished = false;
    for message in Message::parse_stream(output.stdout.as_slice()) {
        match message.context("reading cargo check output")? {
            Message::CompilerMessage(m) => {
                let d = &m.message;
                if !matches!(d.level, cargo_metadata::diagnostic::DiagnosticLevel::Error) {
                    continue;
                }
                let in_sibling = d.spans.iter().any(|s| {
                    s.is_primary && s.file_name.replace('\\', "/").ends_with("src/sibling.rs")
                });
                let code = d.code.as_ref().map_or("", |c| c.code.as_str());
                let what = if in_sibling {
                    format!("{code} {}", d.message).trim_start().to_owned()
                } else {
                    format!("outside the sibling: {code} {}", d.message)
                };
                errors
                    .entry(m.target.name.replace('_', "-"))
                    .or_default()
                    .push(what);
            }
            Message::BuildFinished(_) => finished = true,
            _ => {}
        }
    }
    if !finished {
        bail!(
            "cargo check did not finish a build:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(errors)
}
