# tapestry

A Windows-only BMS player (a 7-key + scratch music game). The authoritative design is [docs/design.md](docs/design.md); the environment and tool versions are in [docs/setup.md](docs/setup.md). When changing a design decision, update design.md first.

## Rules

- **Do not write commercial game names:** Do not put the title, series name, maker name, or online service name of the commercial game this is based on into identifiers, comments, strings, logs, test names, file names, or documents. Use generic terms such as "7-key", "scratch", and "BMS". Do not point at it through a paraphrase either ("the arcade game") to say something matches it; describe the behavior itself. The only exception is the banned-word list file.
- **The evaluator is pure:** `eval` determines results solely from the chart, the input log, and the preset. Do not make it depend on clock, I/O, audio, or rendering crates. Times are integer µs (`i64`) and gauges are fixed-point; do not use floating point.
- **Confine Windows-dependent code to `input`, `audio`, `render`, and `player`:** Keep every other crate building and passing tests on Linux. A floating-point result can differ in its last bits between Windows and Linux, so a test that runs on both does not compare one bit for bit with a value captured on Windows: gate such a capture with `cfg(windows)` and check platform-independent properties or a tolerance on every platform. This applies only to floating-point results; deterministic integer and fixed-point computations keep exact assertions.
- **Development features live only in the `dev-tools` feature:** Do not include the code itself in production builds. Do not hide it behind runtime flags.
- **Do not allocate memory in in-play processing:** This covers input, logic, the audio callback, and per-frame rendering work (design.md "Key Libraries and Algorithms"). That code also uses no `unwrap`, `expect` or indexing unless an `#[expect]` states the invariant that makes it safe; a new in-play module or function goes into `IN_PLAY` in `xtask/src/lints.rs`.
- **No comments by default in Rust code:** Express invariants with types, ownership, `const { assert!(...) }`, validation and tests. Write a comment only for a mechanically checked annotation (`// SAFETY:`, `#[expect(..., reason = "...")]`, `// Covers: <ID>`, `// Source: SF-ddd`, `// Not a source copy:`) or for a rare one- or two-line warning about an external trap (an OS, DX12, driver or library quirk) that types and tests cannot express. Code does not restate design.md, carry a `///` or `//!` essay on every item, or record a changelog.
- **The license follows the layer:** L0–L2 crates, `eval-cli`, and `xtask` are `MIT OR Apache-2.0`; L3 and above, `player`, and `fuzz` (it links `input`) are `GPL-3.0-or-later`. Each crate states its license in its own `Cargo.toml`, and a permissive crate never depends on a GPL crate (design.md "Licenses").
- **No compatibility code before the first release:** Until the first release, every format (records, presets, settings, canonical encodings) may change incompatibly. Bump its version and refuse older versions with a clear error; never convert them, and keep no code that reads or evaluates them.
- **design.md scope:** docs/design.md records player-visible rules, external and crate contracts, and design decisions, each with its status (settled, or provisional / tuned by playing) and a short reason. Internal lock orders, queue mechanics, helper function names and bug-fix procedures stay out of it.
- **Plans and reviews cite design.md:** Each claim a plan makes names its source: the request, design.md "Design Principles", the design.md section the change touches, or a row of design.md "Threat Model"; a claim may also cite a clause of design.md "Behavioral Contract" or a threat by its ID (`T01`). A claim that follows another player names the rule a player can see (design.md "Design Principles", "Reproduce a source's rules, not its byproducts"): "the source does it" is not a source, and a review asks of each copied behaviour whether it is a rule or a byproduct (integer wrap or truncation, `f32`, UTF-16 lengths and charset tables, hash or set order, swallowed exceptions, frame or poll granularity, state an object keeps because it is reused, a library's quirks). What a crafted file may and may not do is decided by "Threat Model": respect its accepted limitations and protected guarantees, and change that policy only with the owner's agreement, updating "Threat Model" first.
- **Mechanisms and verification methods start from standard practice:** A plan that adds a runtime resource, upload or cache mechanism, a timer origin, process supervision, or a verification instrument (recorder, capture, judge, input driver) names the technique games, engines, the OS or game QA use for that problem and any existing instance in this repository it reuses, or states why none fits, before it designs its own. A review asks of each such mechanism in a plan or diff whether a standard technique or an existing instance covers it.
- **Do not put copyrighted charts or audio in the repository:** Build test charts in test code, or write them as small self-made BMS text.
- **The README describes the design:** README.md's feature list follows the scope in design.md, whatever has been implemented so far and whichever milestone or mode comes first. A review checks feature claims against design.md and does not flag a designed feature because it is not implemented yet.

## Commands

Rust and tool versions are pinned with mise. Invoke `cargo` through `mise exec --` (otherwise you do not get the pinned version).

```sh
mise install
mise exec -- lefthook install
mise exec -- cargo xtask check-fmt
mise exec -- cargo clippy --workspace --all-targets -- -D warnings
mise exec -- cargo nextest run --workspace --no-fail-fast
mise exec -- cargo clippy -p player -p game -p audio -p input -p skin-beatoraja -p skin-model --all-targets --features player/dev-tools,game/dev-tools,audio/dev-tools,input/dev-tools,skin-beatoraja/dev-tools,skin-model/dev-tools -- -D warnings
mise exec -- cargo nextest run -p player -p game -p audio -p input -p skin-beatoraja -p skin-model --features player/dev-tools,game/dev-tools,audio/dev-tools,input/dev-tools,skin-beatoraja/dev-tools,skin-model/dev-tools --no-fail-fast
mise exec -- cargo xtask portable nextest run --no-fail-fast
mise exec -- cargo xtask check-arch
mise exec -- cargo xtask check-lints
mise exec -- cargo xtask check-alloc-tests
mise exec -- cargo xtask check-contract
mise exec -- cargo xtask check-fidelity
```

The two `dev-tools` commands build and test the development features, which the workspace commands leave out. Tests run with cargo-nextest, as in CI (docs/setup.md "CI"); the release-profile allocation steps stay `cargo test` as CI's workflow runs them (copy the step's command to run one locally). Run rustfmt per package, as `cargo xtask check-fmt` does: under a long checkout path on Windows, `cargo fmt --all` passes every package's files to one rustfmt and fails with OS error 206. The module doc of each `cargo xtask` command's file in `xtask/src/` holds its exact rules; `cargo xtask check-contract --update` regenerates design.md "Verification". `cargo xtask check-alloc-tests` finds allocation tests by name alone: an integration test that bounds an in-play allocation count is named `alloc` or `*_alloc` (other allocation measurements take other names, such as `alloc_order`), and every `#[test]` in `crates/player/src` that reads `alloc_count`, directly or through a helper, is named `*_alloc`, since CI's "Player allocation guards (release)" step selects the player's guards by that name.

`cargo xtask check-fidelity` checks `docs/fidelity.toml`, the ledger of source behaviour kept on purpose, against the `// Source: SF-ddd` tags, and counts, per file against `xtask/fidelity-baseline.txt`, the code that names a source's internals. A new hit is either a copy kept on purpose (add an entry and tag it), code that only describes the source (put `// Not a source copy: <reason>` directly above it; the marker clears that item's hits alone), or a byproduct to remove. When hits go, `--update` lowers the baseline; no command raises a count.

The fuzz crate `fuzz/` and the test input device's firmware `test-device/firmware/` are outside the workspace: check the fuzz crate with `--manifest-path fuzz/Cargo.toml` (fmt, clippy, test), and the firmware as docs/test-device.md "Building" says, running its clippy both without and with `--features debug-faults`, as CI does. Linux-side tools (fuzzing, Linux builds) run inside `nix develop` via the WSL wrapper script (docs/setup.md "Linux-Side Tools (WSL)"; running the fuzzer is in "Fuzzing"). On Linux, the Windows-only crates can be checked (not tested or run) by cross-compiling with cargo-xwin (docs/setup.md "Windows Cross-Checks on Linux").
