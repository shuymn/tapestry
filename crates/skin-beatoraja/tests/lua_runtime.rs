//! A selection or result skin's runtime through the production path: the
//! header pass, the configured pass keeping its VM, the import routing
//! each callback no expression represents to it, then frames run on the
//! kept VM over the screen's fields (docs/stage3.md S7-07).

mod common;

use skin_beatoraja::lua::Disposition;
#[cfg(feature = "dev-tools")]
use skin_beatoraja::lua::runtime::{CallStatus, Gave, RuntimeNote, Stopped};
use skin_beatoraja::lua::runtime::{FrameBudget, Pool, ScreenRuntime};
use skin_beatoraja::{Cancel, Config, ImportFacts, LuaImported, LuaOutcome, read_lua_header};
use skin_model::ScreenKind;
#[cfg(feature = "dev-tools")]
use skin_model::{RESULT, SELECTION};

/// A Lua selection skin over the selection fixtures' sheet and font, its
/// numbers' `value`s `values` and its `dot` image's `draw` `draw`.
fn entry(prelude: &str, values: &[&str], draw: &str) -> String {
    entry_with(prelude, values, "nil", draw)
}

/// [`entry`], the first number's destination drawn by `number_draw`.
fn entry_with(prelude: &str, values: &[&str], number_draw: &str, draw: &str) -> String {
    let numbers: String = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            format!(
                "{{ id = \"n{i}\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, digit = 4,\n\
                 value = {v} }},\n"
            )
        })
        .collect();
    let dsts: String = (0..values.len())
        .map(|i| {
            format!(
                "{{ id = \"n{i}\", draw = {}, dst = {{ {{ x = 0, y = {}, w = 4, h = 8 }} }} }},\n",
                if i == 0 { number_draw } else { "nil" },
                100 + 10 * i
            )
        })
        .collect();
    format!(
        "local skin = {{ type = 5, name = \"t\", w = 1920, h = 1080 }}\n\
         if not skin_config then return skin end\n\
         local ms = require(\"main_state\")\n\
         {prelude}\n\
         skin.source = {{ {{ id = \"s\", path = \"s.png\" }} }}\n\
         skin.font = {{ {{ id = \"f\", path = \"f.ttf\" }} }}\n\
         skin.image = {{ {{ id = \"dot\", src = \"s\", x = 0, y = 0, w = 8, h = 8 }} }}\n\
         skin.imageset = {{ {{ id = \"set\", images = {{ \"dot\", \"dot\", \"dot\", \"dot\", \"dot\", \"dot\" }} }} }}\n\
         skin.text = {{ {{ id = \"t\", font = \"f\", size = 10, ref = 10 }} }}\n\
         skin.songlist = {{ id = \"list\", center = 0,\n\
           liston = {{ {{ id = \"set\", dst = {{ {{ x = 0, y = 900, w = 300, h = 40 }} }} }} }},\n\
           listoff = {{ {{ id = \"set\", dst = {{ {{ x = 0, y = 900, w = 300, h = 40 }} }} }} }},\n\
           text = {{ {{ id = \"t\", dst = {{ {{ x = 0, y = 0, w = 100, h = 10 }} }} }} }} }}\n\
         skin.value = {{ {numbers} }}\n\
         skin.destination = {{ {{ id = \"list\", dst = {{ {{ x = 0, y = 0, w = 0, h = 0 }} }} }},\n\
           {dsts}\n\
           {{ id = \"dot\", op = {{ 2 }}, draw = {draw},\n\
             dst = {{ {{ x = 500, y = 0, w = 8, h = 8 }} }} }} }}\n\
         return skin\n"
    )
}

/// The configured pass of `text` on a selection scene, keeping its VM.
fn import(text: &str, budget: FrameBudget) -> LuaImported {
    import_in(text, budget).1
}

/// [`import`], with the skin's folder, which its sheet is read from.
fn import_in(text: &str, budget: FrameBudget) -> (tempfile::TempDir, LuaImported) {
    import_with(text, &[], budget)
}

/// [`import_in`], with `files` (name and text) beside the skin.
fn import_with(
    text: &str,
    files: &[(&str, &str)],
    budget: FrameBudget,
) -> (tempfile::TempDir, LuaImported) {
    let d = common::selection::folder("");
    for (name, body) in files {
        common::write(d.path(), name, body.as_bytes());
    }
    common::write(d.path(), "s.luaskin", text.as_bytes());
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let facts = ImportFacts::unavailable(ScreenKind::Selection);
    match h
        .import_runtime(&Config::defaults(h.header()), &facts, &cancel, budget)
        .unwrap()
    {
        LuaOutcome::Imported(i) => (d, i),
        LuaOutcome::Pending(p) => panic!("{p:?}"),
    }
}

/// A selection state's fields for `skin`'s outputs, with `set` named
/// fields given.
#[cfg(feature = "dev-tools")]
fn fields(outputs: usize, set: &[(&str, i32)]) -> Vec<i32> {
    let mut f = vec![0; SELECTION.fields.len() + 2 * outputs];
    for (name, v) in set {
        let (slot, _) = SELECTION.field(name).unwrap();
        f[usize::from(slot)] = *v;
    }
    f
}

/// Each output's value, after the schema's fields.
#[cfg(feature = "dev-tools")]
fn outputs(f: &[i32]) -> Vec<i32> {
    f[SELECTION.fields.len()..]
        .iter()
        .step_by(2)
        .copied()
        .collect()
}

fn runtime(i: &mut LuaImported) -> &mut ScreenRuntime {
    i.runtime.as_mut().expect("a runtime")
}

/// Off play no program runs: a root that reaches integer arithmetic able
/// to leave `i32` keeps `Range` from the expression proof, and with the
/// kept VM the bounded runtime, while one whose large arithmetic is
/// discarded lowers, as on play (the expressions emit only what the root
/// reaches); the control, a read alone, lowers.
#[test]
fn large_arithmetic_off_play_lowers_only_when_discarded() {
    let values = [
        "function() local n = ms.number(77) return n * n * n * n end",
        "function() local n = ms.number(77) local u = n * n * n * n return 1 end",
        "function() return ms.number(77) end",
    ];
    let text = entry("", &values, "nil");
    let numbers = |c: &[Disposition]| c.get(..3).map(<[Disposition]>::to_vec);
    let lowered = Disposition::Lowered;
    // Without the kept VM: refused by role.
    let d = common::selection::folder("");
    common::write(d.path(), "s.luaskin", text.as_bytes());
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let facts = ImportFacts::unavailable(ScreenKind::Selection);
    let i = match h
        .import(&Config::defaults(h.header()), &facts, &cancel)
        .unwrap()
    {
        LuaOutcome::Imported(i) => i,
        LuaOutcome::Pending(p) => panic!("{p:?}"),
    };
    assert_eq!(
        numbers(&i.callbacks),
        Some(vec![
            Disposition::Replaced(skin_beatoraja::lua::Unsupported::Range),
            lowered,
            lowered,
        ]),
        "{:?}",
        i.callbacks
    );
    // With it: the bounded runtime.
    let i = import(&text, FrameBudget::Unlimited);
    assert_eq!(
        numbers(&i.callbacks),
        Some(vec![Disposition::Runtime, lowered, lowered]),
        "{:?}",
        i.callbacks
    );
}

/// C1, C4, C8, C12: callbacks no expression represents run on the kept
/// VM; their reads answer from the screen's fields through the profile,
/// an omitted id with the source's value in the feature's absence; a
/// loader reached through a captured alias or a table field raises the
/// fault marker; an ordinary error gives the source's 0; results convert
/// as the source's `toint` and `toboolean`.
#[cfg(feature = "dev-tools")]
#[test]
fn callbacks_run_on_the_kept_vm() {
    let mut i = import(
        &entry(
            "local req = require\nlocal held = { d = dofile }",
            &[
                "function() return ms.number(77) / 2 end",
                "function() return ms.number(354) + 7 end",
                "function() return ms.number(283) end",
                "function() req(\"x\") return 5 end",
                "function() held.d(\"x\") return 5 end",
                "function() error(\"boom\") end",
            ],
            "function() return ms.number(77) / 2 > 1 end",
        ),
        FrameBudget::Unlimited,
    );
    let routed = i
        .callbacks
        .iter()
        .filter(|d| **d == Disposition::Runtime)
        .count();
    assert_eq!(routed, 7, "{:?}", i.callbacks);
    assert_eq!(i.imported.skin.outputs(), 7);
    let n = runtime(&mut i).outputs();
    assert_eq!(n, 7);
    let mut f = fields(
        n,
        &[
            ("selected.plays", 9),
            ("selected.played", 1),
            ("cursor.chart", 1),
        ],
    );
    runtime(&mut i).frame(&mut f, &[]);
    // 9 / 2 = 4.5 converts to 4; 0 + 7; the rival's count with no rival is
    // hidden; the two loaders and the error give 0; the draw is true.
    let st = runtime(&mut i).status().to_vec();
    assert_eq!(outputs(&f), [4, 7, i32::MIN, 0, 0, 0, 1], "{st:?}");
    let status = runtime(&mut i).status().to_vec();
    assert_eq!(
        status,
        [
            CallStatus::Ok,
            CallStatus::Ok,
            CallStatus::Ok,
            CallStatus::Error,
            CallStatus::Error,
            CallStatus::Error,
            CallStatus::Ok
        ]
    );
    let book = runtime(&mut i).notes();
    let notes = &book.list;
    assert_eq!(book.dropped, 0);
    assert!(
        notes
            .iter()
            .any(|n| matches!(n, RuntimeNote::ImportOnly { at: Some(_) })),
        "{notes:?}"
    );
    for (want, value) in [(354, 0), (283, i32::MIN)] {
        assert!(
            notes.iter().any(|n| matches!(n,
                RuntimeNote::Absent { api: "number", id, gave: Gave::Int(v), .. }
                    if *id == want && *v == value)),
            "{notes:?}"
        );
    }
    // The runtime keeps running: the next frame answers the new fields.
    let mut f = fields(
        n,
        &[
            ("selected.plays", 1),
            ("selected.played", 1),
            ("cursor.chart", 1),
        ],
    );
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [0, 7, i32::MIN, 0, 0, 0, 0]);
    // One bridge per profile-known id read (77), kept across frames.
    assert_eq!(runtime(&mut i).counters().bridges, 1);
}

/// C3's gate: a draw whose `op` before it is false is not called; every
/// slot is still written that frame.
#[cfg(feature = "dev-tools")]
#[test]
fn a_false_gate_skips_the_call() {
    let mut i = import(
        &entry(
            "local calls = 0",
            &["function() return calls end"],
            "function() calls = calls + 1 return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    let mut f = fields(n, &[]);
    // A stale output from an earlier frame is overwritten.
    let last = f.len() - 2;
    f[last] = 1;
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(runtime(&mut i).status()[1], CallStatus::Skipped);
    assert_eq!(outputs(&f), [0, 0]);
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    // The draw ran once a frame on the two chart frames; the value read
    // its count before the second.
    assert_eq!(outputs(&f), [1, 1]);
}

/// C8: a callback past the frame's budget gives its constant; after three
/// such frames the runtime stops, every slot its constant from then on,
/// and frames keep running.
// Covers: T09
#[cfg(feature = "dev-tools")]
#[test]
fn the_budget_stops_the_runtime_after_three_frames() {
    let mut i = import(
        &entry(
            "",
            &[
                "function() while true do end end",
                "function() return ms.number(77) / 1 end",
            ],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    for frame in 0..3 {
        let mut f = fields(n, &[("cursor.chart", 1)]);
        runtime(&mut i).frame(&mut f, &[]);
        assert_eq!(outputs(&f), [0, 0], "frame {frame}");
        assert_eq!(
            runtime(&mut i).status(),
            [CallStatus::Budget, CallStatus::Budget]
        );
    }
    assert_eq!(runtime(&mut i).stopped(), Some(Stopped::Budget));
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [0, 0]);
    assert!(
        runtime(&mut i)
            .status()
            .iter()
            .all(|s| *s == CallStatus::Stopped)
    );
    assert!(runtime(&mut i).notes().stops.budget);
}

/// One frame of a runtime whose first callback is `body` and whose second
/// reads a live id, with the frame time `time`: the statuses, and the
/// instructions and host calls the frame spent.
#[cfg(feature = "dev-tools")]
fn over(body: &str, time: std::time::Duration) -> (Vec<CallStatus>, u64, u64) {
    let mut i = import(
        &entry(
            "",
            &[body, "function() return ms.number(77) / 1 end"],
            "function() return true end",
        ),
        FrameBudget::Wall(time),
    );
    let n = runtime(&mut i).outputs();
    let mut f = fields(n, &[("cursor.chart", 1)]);
    let before = runtime(&mut i).counters();
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [0, 0]);
    let after = runtime(&mut i).counters();
    (
        runtime(&mut i).status().to_vec(),
        after.instructions - before.instructions,
        after.host_calls - before.host_calls,
    )
}

/// C8, §3.5: each of the frame's caps stops a call on its own, the frame's
/// later calls given their constants: the instructions with time to
/// spare, the host calls within the instructions and time, the time with
/// instructions to spare.
// Covers: T09
#[cfg(feature = "dev-tools")]
#[test]
fn each_frame_cap_stops_a_call_alone() {
    use skin_beatoraja::lua::limits::{INSTRUCTION_STEP, RUNTIME_HOST_CALLS, RUNTIME_INSTRUCTIONS};
    let budget = [CallStatus::Budget, CallStatus::Budget];
    let long = std::time::Duration::from_secs(10);
    let (st, ins, _) = over("function() while true do end end", long);
    assert_eq!(st, budget);
    assert!(
        (RUNTIME_INSTRUCTIONS - u64::from(INSTRUCTION_STEP)..=RUNTIME_INSTRUCTIONS).contains(&ins),
        "{ins}"
    );
    let (st, ins, calls) = over(
        "function() for _ = 1, 3000 do ms.number(77) end return 1 end",
        long,
    );
    assert_eq!(st, budget);
    assert_eq!(calls, u64::from(RUNTIME_HOST_CALLS));
    assert!(ins < RUNTIME_INSTRUCTIONS / 2, "{ins}");
    let (st, ins, _) = over(
        "function() while true do end end",
        std::time::Duration::ZERO,
    );
    assert_eq!(st, budget);
    assert!(ins < RUNTIME_INSTRUCTIONS / 2, "{ins}");
}

#[cfg(feature = "dev-tools")]
#[test]
fn an_overflowing_wall_budget_fails_closed() {
    use skin_beatoraja::lua::limits::RUNTIME_INSTRUCTIONS;
    let (st, ins, _) = over("function() while true do end end", std::time::Duration::MAX);
    assert_eq!(st, [CallStatus::Budget, CallStatus::Budget]);
    assert!(ins < RUNTIME_INSTRUCTIONS / 2, "{ins}");
}

/// C8: a panic while a host read holds the context's lock poisons it; the
/// runtime stops through the panic, and the context is read through the
/// poisoned lock from then on, with no second panic: frames, counters,
/// notes and the drop.
#[cfg(feature = "dev-tools")]
#[test]
fn a_poisoned_context_is_read_through() {
    let mut i = import(
        &entry(
            "",
            &["function() pcall(function() return ms.number(77) end) return 3 end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(runtime(&mut i).counters().bridges, 1);
    skin_beatoraja::lua::vm_hooks::panic_holding_context();
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(runtime(&mut i).stopped(), Some(Stopped::Panic));
    for _ in 0..2 {
        let mut f = fields(n, &[("cursor.chart", 1)]);
        runtime(&mut i).frame(&mut f, &[]);
        assert_eq!(outputs(&f), [0]);
    }
    assert_eq!(runtime(&mut i).counters().bridges, 1);
    assert!(runtime(&mut i).notes().stops.panic);
    drop(i);
}

/// The runtime's sampled high-water is the kept VM's own (dev-tools,
/// the S7-07d gate): a large heap the import's passes left and freed is
/// not reported as the runtime's, and a runtime frame holding more than
/// the import's high-water is.
#[cfg(feature = "dev-tools")]
#[test]
fn the_runtime_high_water_is_the_kept_vms_own() {
    let mut i = import(
        &entry(
            "local calls = 0 local big = {} for k = 1, 100000 do big[k] = k end big = nil",
            &["function() calls = calls + 1 return 1 end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(
        runtime(&mut i).runtime_peak(),
        None,
        "the import's peak is not the VM's"
    );
    let mut i = import(
        &entry(
            "",
            &[
                "function() local s = \"x\" for _ = 1, 21 do s = s .. s end \
           for _ = 1, 300 do end return #s > 0 and 1 or 0 end",
            ],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(runtime(&mut i).stopped(), None);
    let peak = runtime(&mut i).runtime_peak();
    assert!(peak.is_some_and(|p| p >= 2 << 20), "{peak:?}");
}

/// C8: the kept VM's memory cap stops the runtime at once.
// Covers: T09
#[cfg(feature = "dev-tools")]
#[test]
fn the_memory_cap_stops_the_runtime() {
    let mut i = import(
        &entry(
            "",
            &["function() local s = \"x\" for _ = 1, 40 do s = s .. s end return 1 end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(runtime(&mut i).stopped(), Some(Stopped::Memory));
    assert_eq!(outputs(&f), [0]);
}

/// C8, §4: a configured pass that leaves more than the runtime's memory
/// cap reachable from a routed callback is refused at the import, its VM
/// not kept; one whose large heap nothing reaches keeps its VM.
// Covers: T09
#[test]
fn a_kept_heap_over_the_cap_refuses_the_import() {
    // 64 distinct strings of 512 KiB: 32 MiB, under the import's cap.
    let big = "local s = \"x\" for _ = 1, 19 do s = s .. s end
               local t = {} for k = 1, 64 do t[k] = s .. k end";
    let text = entry(
        big,
        &["function() return #t / 1 end"],
        "function() return true end",
    );
    let d = common::selection::folder("");
    common::write(d.path(), "s.luaskin", text.as_bytes());
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let facts = ImportFacts::unavailable(ScreenKind::Selection);
    let e = h
        .import_runtime(
            &Config::defaults(h.header()),
            &facts,
            &cancel,
            FrameBudget::Unlimited,
        )
        .unwrap_err();
    assert!(
        matches!(
            e,
            skin_beatoraja::ImportError::Lua {
                why: skin_beatoraja::lua::LuaWhy::Limit(skin_beatoraja::lua::LuaLimit::Memory),
                ..
            }
        ),
        "{e:?}"
    );
    // The same heap, dropped before the callback is made, is collected.
    let freed = format!(
        "{big}
t = nil"
    );
    let mut i = import(
        &entry(
            &freed,
            &["function() return ms.number(77) / 2 end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    assert_eq!(runtime(&mut i).outputs(), 1);
}

/// C14: the notes are capped; further occurrences are counted, and a
/// fresh id each frame keeps no more.
#[cfg(feature = "dev-tools")]
#[test]
fn notes_are_capped() {
    let mut i = import(
        &entry(
            "local k = 0",
            &["function() k = k + 1 return ms.number(100000 + k) end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    let cap = skin_beatoraja::limits::MAX_NOTES;
    // Each frame reads one fresh id: frames run until ten reads past the
    // cap were counted (bounded).
    let mut frames = 0;
    while runtime(&mut i).notes().dropped < 10 && frames < 4 * cap {
        let mut f = fields(n, &[]);
        runtime(&mut i).frame(&mut f, &[]);
        frames += 1;
    }
    let book = runtime(&mut i).notes();
    let (notes, dropped) = (book.list, book.dropped);
    assert_eq!(notes.len(), cap);
    assert!(dropped >= 10, "{dropped} after {frames} frames");
    // Unknown ids are not cached: no bridge was kept for them.
    assert_eq!(runtime(&mut i).counters().bridges, 0);
}

/// C14, O6: the runtimes of one screen lifetime share its note book: a
/// callback's error, keyed by its source site (not its index), is kept
/// once whichever import's runtime raises it, and a fresh book (the next lifetime) keeps
/// it again.
#[cfg(feature = "dev-tools")]
#[test]
fn a_shared_book_keeps_a_sites_error_once_per_lifetime() {
    use skin_beatoraja::lua::runtime::NoteBook;
    let text = entry(
        "local k = 0",
        &["function() k = k + 1 error(\"x\") end"],
        "function() return true end",
    );
    let (mut a, mut b) = (
        import(&text, FrameBudget::Unlimited),
        import(&text, FrameBudget::Unlimited),
    );
    let errors = |book: &NoteBook| {
        book.notes()
            .list
            .iter()
            .filter(|n| matches!(n, RuntimeNote::CallbackError { .. }))
            .count()
    };
    let book = NoteBook::new();
    runtime(&mut a).use_notes(&book);
    runtime(&mut b).use_notes(&book);
    for i in [&mut a, &mut b] {
        let n = runtime(i).outputs();
        runtime(i).frame(&mut fields(n, &[]), &[]);
        assert_eq!(runtime(i).status(), [CallStatus::Error]);
    }
    assert_eq!(errors(&book), 1);
    // The same callback index at another line is another site.
    let mut c = import(
        &entry(
            "local k = 0
local pad = 1",
            &["function() k = k + 1 error(\"x\") end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    runtime(&mut c).use_notes(&book);
    let n = runtime(&mut c).outputs();
    runtime(&mut c).frame(&mut fields(n, &[]), &[]);
    assert_eq!(errors(&book), 2);
    let fresh = NoteBook::new();
    runtime(&mut b).use_notes(&fresh);
    let n = runtime(&mut b).outputs();
    runtime(&mut b).frame(&mut fields(n, &[]), &[]);
    assert_eq!((errors(&fresh), errors(&book)), (1, 2));
}

/// C14: the cap is the book's: once one runtime filled it, another's new
/// note is counted, not kept.
#[cfg(feature = "dev-tools")]
#[test]
fn a_shared_book_caps_every_runtime_together() {
    use skin_beatoraja::lua::runtime::NoteBook;
    let mut a = import(
        &entry(
            "local k = 0",
            &["function() k = k + 1 return ms.number(100000 + k) end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let mut b = import(
        &entry(
            "",
            &["function() return ms.number(99999) / 2 end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let book = NoteBook::new();
    runtime(&mut a).use_notes(&book);
    runtime(&mut b).use_notes(&book);
    let cap = skin_beatoraja::limits::MAX_NOTES;
    let mut frames = 0;
    while book.notes().list.len() < cap && frames < 2 * cap {
        let n = runtime(&mut a).outputs();
        runtime(&mut a).frame(&mut fields(n, &[]), &[]);
        frames += 1;
    }
    let before = book.notes().dropped;
    let n = runtime(&mut b).outputs();
    runtime(&mut b).frame(&mut fields(n, &[]), &[]);
    let held = book.notes();
    let (notes, dropped) = (held.list, held.dropped);
    assert_eq!(notes.len(), cap);
    assert_eq!(dropped, before + 1);
    assert!(
        !notes
            .iter()
            .any(|n| matches!(n, RuntimeNote::Absent { id: 99999, .. }))
    );
}

/// C2: with no callback for the runtime, or through `import`, no VM is
/// kept.
#[test]
fn no_runtime_without_a_routed_callback() {
    let i = import(
        &entry(
            "",
            &["function() return ms.number(77) end"],
            "function() return ms.option(2) end",
        ),
        FrameBudget::Unlimited,
    );
    assert!(i.runtime.is_none());
    assert_eq!(i.imported.skin.outputs(), 0);
    let d = common::selection::folder("");
    let text = entry("", &["function() return ms.number(77) / 2 end"], "true");
    common::write(d.path(), "s.luaskin", text.as_bytes());
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let facts = ImportFacts::unavailable(ScreenKind::Selection);
    let LuaOutcome::Imported(i) = h
        .import(&Config::defaults(h.header()), &facts, &cancel)
        .unwrap()
    else {
        panic!()
    };
    assert!(i.runtime.is_none());
    assert!(!i.callbacks.contains(&Disposition::Runtime));
}

/// The runtime moves to the screen's thread.
#[cfg(feature = "dev-tools")]
#[test]
fn the_runtime_is_send() {
    fn send<T: Send>() {}
    send::<ScreenRuntime>();
    let mut i = import(
        &entry(
            "",
            &["function() return ms.number(77) / 2 end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let mut rt = i.runtime.take().unwrap();
    let n = rt.outputs();
    let out = std::thread::spawn(move || {
        let mut f = fields(
            n,
            &[
                ("selected.plays", 8),
                ("selected.played", 1),
                ("cursor.chart", 1),
            ],
        );
        rt.frame(&mut f, &[]);
        outputs(&f)
    })
    .join()
    .unwrap();
    assert_eq!(out, [4]);
}

/// C1: at runtime, every loader and import-only capability raises the
/// fault marker however a callback reaches it: the global, a renamed
/// local, an upvalue of a helper, a table field, and `require` of a module
/// it already loaded, a host module or a file module the pass cached,
/// refused before the cached return.
// Covers: T09
#[cfg(feature = "dev-tools")]
#[test]
fn loaders_raise_at_runtime_however_reached() {
    let (_d, mut i) = import_with(
        &entry(
            "local load = require\n\
         local m = require(\"m\")\n\
         local function via(f) return function() return f(\"main_state\") end end\n\
         local up = via(require)\n\
         local held = { r = require, d = dofile }\n\
         local cfg = skin_config",
            &[
                "function() require(\"main_state\") return 5 end",
                "function() load(\"main_state\") return 5 end",
                "function() up() return 5 end",
                "function() held.r(\"main_state\") return 5 end",
                "function() held.d(\"x.lua\") return 5 end",
                "function() dofile(\"x.lua\") return 5 end",
                "function() cfg.get_path(\"s.png\") return 5 end",
                "function() require(\"m\") return 5 end",
                "function() return m.v + 4 + ms.number(77) * 0 end",
                "function() return 5 + ms.number(77) * 0 end",
            ],
            "function() return true end",
        ),
        &[("m.lua", "return { v = 1 }")],
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    let status = runtime(&mut i).status().to_vec();
    assert_eq!(outputs(&f), [0, 0, 0, 0, 0, 0, 0, 0, 5, 5], "{status:?}");
    assert!(
        status[..8].iter().all(|s| *s == CallStatus::Error),
        "{status:?}"
    );
    let notes = runtime(&mut i).notes().list;
    assert!(
        notes
            .iter()
            .any(|n| matches!(n, RuntimeNote::ImportOnly { at: Some(_) })),
        "{notes:?}"
    );
    // The phase stays: the next frame raises again.
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [0, 0, 0, 0, 0, 0, 0, 0, 5, 5]);
}

/// At runtime a `dofile` of a name that leads to no file is the
/// import-only fault, never the ordinary error the import gives: a
/// protected call does not resume after it, through the global, a
/// retained alias or an upvalue, and `xpcall` runs no handler. Each
/// callback would return its own non-zero value if control came back;
/// an ordinary error under `pcall` does resume (29), and a later
/// callback still runs (5). Each fault is noted at its own callback.
// Covers: T09
#[cfg(feature = "dev-tools")]
#[test]
fn a_runtime_absent_load_stays_the_fault_however_protected() {
    let text = entry(
        "local held = { d = dofile }\n\
         local function via(f) return function(n) return f(n) end end\n\
         local up = via(dofile)",
        &[
            "function() pcall(dofile, \"none.lua\") return 7 end",
            "function() pcall(held.d, \"none.lua\") return 11 end",
            "function() pcall(up, \"none.lua\") return 13 end",
            "function() local ok, r = xpcall(dofile, function() return 17 end, \"none.lua\") \
             if not ok and r == 17 then return 19 end return 23 end",
            "function() pcall(error, \"x\") return 29 end",
            "function() return 5 + ms.number(77) * 0 end",
        ],
        "function() return true end",
    );
    let (_d, mut i) = import_with(&text, &[], FrameBudget::Unlimited);
    let n = runtime(&mut i).outputs();
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    let status = runtime(&mut i).status().to_vec();
    assert_eq!(outputs(&f), [0, 0, 0, 0, 29, 5], "{status:?}");
    assert!(
        status[..4].iter().all(|s| *s == CallStatus::Error),
        "{status:?}"
    );
    let notes = located(&runtime(&mut i).notes().list);
    for needle in [
        "function() pcall(dofile,",
        "function() pcall(held.d,",
        "function() pcall(up,",
        "function() local ok, r = xpcall(",
    ] {
        let (l, c) = place(&text, needle);
        let at = Some(("s.luaskin".to_owned(), l, c));
        assert!(
            notes.contains(&("import-only".to_owned(), at)),
            "{needle}: {notes:?}"
        );
    }
}

/// The source's object order (docs/stage3.md S7-07): a number's value is
/// read first, and its draws run only when it is not a sentinel
/// (`SkinNumber.java:138-150`).
#[cfg(feature = "dev-tools")]
#[test]
fn a_sentinel_value_skips_its_draws() {
    let mut i = import(
        &entry_with(
            "local calls = 0",
            &[
                "function() return ms.number(77) / 1 end",
                "function() return calls end",
            ],
            "function() calls = calls + 1 return true end",
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    assert_eq!(n, 3);
    // No chart under the cursor: the plays are hidden, the draw not run.
    let mut f = fields(n, &[]);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(runtime(&mut i).status()[1], CallStatus::Skipped);
    assert_eq!(outputs(&f), [i32::MIN, 0, 0]);
    let mut f = fields(
        n,
        &[
            ("selected.plays", 3),
            ("selected.played", 1),
            ("cursor.chart", 1),
        ],
    );
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [3, 1, 1]);
}

/// The source hides a number whose value is a sentinel on every screen
/// (`SkinNumber.java:135-147`): a selection number whose runtime value is
/// `Integer.MIN_VALUE` draws no digit, beside one that draws its value.
#[cfg(feature = "dev-tools")]
#[test]
fn a_sentinel_number_draws_nothing_on_selection() {
    let (_d, mut i) = import_in(
        &entry(
            "",
            &[
                "function() return ms.number(283) end",
                "function() return ms.number(77) / 1 end",
            ],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    let mut f = fields(
        n,
        &[
            ("selected.plays", 42),
            ("selected.played", 1),
            ("cursor.chart", 1),
        ],
    );
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [i32::MIN, 42]);
    let mut s = common::selection::Sel::new(i.imported.skin);
    s.sel
        .outputs_mut()
        .copy_from_slice(&f[SELECTION.fields.len()..]);
    let digits = s.digits(0);
    assert!(digits.ends_with("42"), "{digits}");
    assert!(!digits.contains("3648"), "{digits}");
    assert_eq!(digits.trim_start_matches('0'), "42", "{digits}");
}

/// P12: a runtime value past `i32`, the integer `1 << 32` or the float
/// `2^32`, converts to `i32::MAX`, truncated and saturated, which no
/// number draws: its number shows no digit and its draws are skipped,
/// where the low 32 bits (0) would draw a 0 and run them.
#[cfg(feature = "dev-tools")]
#[test]
fn a_value_past_i32_saturates_and_draws_nothing() {
    for value in [
        "function() return ms.number(77) * 0 + (1 << 32) end",
        "function() return ms.number(77) * 0 + 2^32 end",
    ] {
        let (_d, mut i) = import_in(
            &entry_with(
                "local calls = 0",
                &[value, "function() return calls + 5 end"],
                "function() calls = calls + 1 return true end",
                "function() return true end",
            ),
            FrameBudget::Unlimited,
        );
        let n = runtime(&mut i).outputs();
        assert_eq!(n, 3, "{value}");
        let mut f = fields(
            n,
            &[
                ("selected.plays", 3),
                ("selected.played", 1),
                ("cursor.chart", 1),
            ],
        );
        runtime(&mut i).frame(&mut f, &[]);
        assert_eq!(runtime(&mut i).status()[1], CallStatus::Skipped, "{value}");
        assert_eq!(outputs(&f), [i32::MAX, 0, 5], "{value}");
        let mut s = common::selection::Sel::new(i.imported.skin);
        s.sel
            .outputs_mut()
            .copy_from_slice(&f[SELECTION.fields.len()..]);
        // Only the second number's 5: no digit of the first.
        assert_eq!(s.digits(0), "5", "{value}");
    }
}

/// P6: a runtime value that is a string is read as a numeral, then
/// converted as a number: whitespace trimmed (a tab too), a sign before
/// `0x`; a string that is none, `0x[`, is 0.
#[cfg(feature = "dev-tools")]
#[test]
fn a_runtime_string_value_is_read_as_a_numeral() {
    let (_d, mut i) = import_in(
        &entry(
            "",
            &[
                "function() if ms.number(77) >= 0 then return \"\\t12\" end end",
                "function() if ms.number(77) >= 0 then return \"-0x10\" end end",
                "function() if ms.number(77) >= 0 then return \"0x[\" end end",
            ],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    assert_eq!(n, 3);
    let mut f = fields(
        n,
        &[
            ("selected.plays", 3),
            ("selected.played", 1),
            ("cursor.chart", 1),
        ],
    );
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [12, -16, 0]);
}

/// A value's string is charged one instruction per byte before it is read
/// as a numeral (design.md "Threat Model", T09): `"1."` and 8 MiB of
/// zeros, built once at load, is past the frame's instructions, so its
/// call gives its constant with the budget's status, unread, and after
/// three such frames the runtime stops. With no time budget in the way,
/// only the charge refuses it.
#[cfg(feature = "dev-tools")]
#[test]
fn a_long_numeral_string_is_charged_before_it_is_read() {
    let (_d, mut i) = import_in(
        &entry(
            "local zeros = '0' for _ = 1, 23 do zeros = zeros .. zeros end local s = '1.' .. zeros zeros = nil",
            &["function() return s end"],
            "nil",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    assert_eq!(n, 1);
    let mut f = fields(n, &[]);
    for frame in 0..3 {
        assert_eq!(runtime(&mut i).stopped(), None, "{frame}");
        runtime(&mut i).frame(&mut f, &[]);
        assert_eq!(outputs(&f), [0], "{frame}");
        assert_eq!(runtime(&mut i).status(), [CallStatus::Budget], "{frame}");
    }
    assert_eq!(runtime(&mut i).stopped(), Some(Stopped::Budget));
}

/// A numeral string within the frame's instructions is read whole: 65 536
/// leading zeros and `123`.
#[cfg(feature = "dev-tools")]
#[test]
fn a_numeral_string_within_the_budget_is_read_whole() {
    let (_d, mut i) = import_in(
        &entry(
            "local z = '0' for _ = 1, 16 do z = z .. z end local s = z .. '123'",
            &["function() return s end"],
            "nil",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    let mut f = fields(n, &[]);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(runtime(&mut i).status()[0], CallStatus::Ok);
    assert_eq!(outputs(&f), [123]);
}

/// `text` with two image sets of one `dot` appended, chosen by `a` and
/// `b`, each drawn by its own draw callback.
#[cfg(feature = "dev-tools")]
fn with_sets(text: &str, a: &str, a_draw: &str, b: &str, b_draw: &str) -> String {
    text.replace(
        "return skin\n",
        &format!(
            "skin.imageset[#skin.imageset + 1] = {{ id = \"sa\", images = {{ \"dot\" }}, value = {a} }}\n\
             skin.imageset[#skin.imageset + 1] = {{ id = \"sb\", images = {{ \"dot\" }}, value = {b} }}\n\
             skin.destination[#skin.destination + 1] = {{ id = \"sa\", draw = {a_draw},\n\
               dst = {{ {{ x = 600, y = 0, w = 8, h = 8 }} }} }}\n\
             skin.destination[#skin.destination + 1] = {{ id = \"sb\", draw = {b_draw},\n\
               dst = {{ {{ x = 700, y = 0, w = 8, h = 8 }} }} }}\n\
             return skin\n"
        ),
    )
}

/// The source checks an image set's selector before its draw conditions
/// (`SkinImage.java:127-132`), whatever backs the selector: a negative
/// lowered selector (a constant) or runtime one (a property hidden with no
/// chart under the cursor) skips the set's runtime draw, so its side
/// effect never reaches a later callback; a selector that is not negative
/// lets it run.
#[cfg(feature = "dev-tools")]
#[test]
fn a_negative_selector_skips_its_runtime_draws() {
    let text = with_sets(
        &entry(
            "local ca, cb = 0, 0",
            &["function() return ca end", "function() return cb end"],
            "function() return true end",
        ),
        "function() return -1 end",
        "function() ca = ca + 1 return true end",
        "function() return ms.number(77) end",
        "function() cb = cb + 1 return true end",
    );
    let mut i = import(&text, FrameBudget::Unlimited);
    let n = runtime(&mut i).outputs();
    // The two counters, the first set's draw, the second set's value and
    // draw.
    assert_eq!(n, 5, "{:?}", i.callbacks);
    let set = |chart| {
        fields(
            n,
            &[
                ("selected.plays", 200),
                ("selected.played", chart),
                ("cursor.chart", chart),
            ],
        )
    };
    assert_eq!(
        i.callbacks
            .iter()
            .filter(|d| **d == Disposition::Lowered)
            .count(),
        2,
        "{:?}",
        i.callbacks
    );
    // No chart: both selectors negative.
    for _ in 0..2 {
        let mut f = set(0);
        runtime(&mut i).frame(&mut f, &[]);
        assert_eq!(outputs(&f), [0, 0, 0, i32::MIN, 0]);
        let st = runtime(&mut i).status().to_vec();
        assert_eq!([st[2], st[4]], [CallStatus::Skipped; 2], "{st:?}");
    }
    // A chart with 200 plays: the property-backed selector is 200, its
    // draw runs.
    for _ in 0..2 {
        let mut f = set(1);
        runtime(&mut i).frame(&mut f, &[]);
    }
    let mut f = set(1);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [0, 2, 0, 200, 1]);
}

/// The same with a selector from `ref` alone (image index 370, the selected
/// row's clear type, −1 with no played chart under the cursor): its runtime
/// draw runs only when the selector is not negative.
#[cfg(feature = "dev-tools")]
#[test]
fn a_negative_ref_selector_skips_its_runtime_draws() {
    let text = entry(
        "local c = 0",
        &["function() return c end"],
        "function() return true end",
    )
    .replace(
        "return skin\n",
        "skin.imageset[#skin.imageset + 1] = { id = \"sr\", ref = 370, images = { \"dot\" } }\n\
         skin.destination[#skin.destination + 1] = { id = \"sr\",\n\
           draw = function() c = c + 1 return true end,\n\
           dst = { { x = 600, y = 0, w = 8, h = 8 } } }\n\
         return skin\n",
    );
    let mut i = import(&text, FrameBudget::Unlimited);
    let n = runtime(&mut i).outputs();
    // The counter and the draw.
    assert_eq!(n, 2, "{:?}", i.callbacks);
    let set = |played| fields(n, &[("selected.played", played), ("cursor.chart", 1)]);
    for _ in 0..2 {
        let mut f = set(0);
        runtime(&mut i).frame(&mut f, &[]);
        assert_eq!(outputs(&f), [0, 0]);
        assert_eq!(runtime(&mut i).status()[1], CallStatus::Skipped);
    }
    // A played chart: the selector is its lamp index, 0, so the draw runs.
    for _ in 0..2 {
        let mut f = set(1);
        runtime(&mut i).frame(&mut f, &[]);
    }
    let mut f = set(1);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [2, 1]);
}

/// A grouped image (`len` above 1) selects by its `ref` as an image set
/// does (`SkinImage.java:127-132`): its runtime draw runs only when that
/// selector is not negative.
#[cfg(feature = "dev-tools")]
#[test]
fn a_grouped_image_s_negative_ref_skips_its_runtime_draws() {
    let text = entry(
        "local c = 0",
        &["function() return c end"],
        "function() return true end",
    )
    .replace(
        "return skin\n",
        "skin.image[#skin.image + 1] = { id = \"gr\", src = \"s\", x = 0, y = 0, w = 8, h = 8, divx = 2, len = 2, ref = 370 }\n\
         skin.destination[#skin.destination + 1] = { id = \"gr\",\n\
           draw = function() c = c + 1 return true end,\n\
           dst = { { x = 600, y = 0, w = 8, h = 8 } } }\n\
         return skin\n",
    );
    let mut i = import(&text, FrameBudget::Unlimited);
    let n = runtime(&mut i).outputs();
    assert_eq!(n, 2, "{:?}", i.callbacks);
    let set = |played| fields(n, &[("selected.played", played), ("cursor.chart", 1)]);
    for _ in 0..2 {
        let mut f = set(0);
        runtime(&mut i).frame(&mut f, &[]);
        assert_eq!(outputs(&f), [0, 0]);
        assert_eq!(runtime(&mut i).status()[1], CallStatus::Skipped);
    }
    for _ in 0..2 {
        let mut f = set(1);
        runtime(&mut i).frame(&mut f, &[]);
    }
    let mut f = set(1);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [2, 1]);
}

/// C4 on a result screen: a read answers through the result profile's
/// bridge over the result state, absent-feature ids with the source's
/// value.
#[cfg(feature = "dev-tools")]
#[test]
fn a_result_skin_runs_its_callbacks() {
    let tables = "local ms = require(\"main_state\")\n\
        skin.value[2] = { id = \"r\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, \
            digit = 4, value = function() return ms.number(71) / 2 end }\n\
        skin.value[3] = { id = \"q\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, \
            digit = 4, value = function() return ms.number(385) + 1000 end }";
    let dsts = "{ id = \"r\", dst = { { x = 0, y = 120, w = 4, h = 8 } } },\n\
        { id = \"q\", dst = { { x = 0, y = 140, w = 4, h = 8 } } },";
    let d = common::result::sheet();
    common::write(
        d.path(),
        "s.luaskin",
        common::result::graph_lua(tables, dsts).as_bytes(),
    );
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let facts = common::result::facts(None);
    let LuaOutcome::Imported(mut i) = h
        .import_runtime(
            &Config::defaults(h.header()),
            &facts,
            &cancel,
            FrameBudget::Unlimited,
        )
        .unwrap()
    else {
        panic!()
    };
    let n = runtime(&mut i).outputs();
    assert_eq!(n, 2);
    let mut f = vec![0; RESULT.fields.len() + 2 * n];
    for (name, v) in [("result.valid", 1), ("ex_score", 9)] {
        let (slot, _) = RESULT.field(name).unwrap();
        f[usize::from(slot)] = v;
    }
    runtime(&mut i).frame(&mut f, &[]);
    let out: Vec<i32> = f[RESULT.fields.len()..]
        .iter()
        .step_by(2)
        .copied()
        .collect();
    // 9 / 2; with no ranking data the IR score is `Integer.MIN_VALUE`, and
    // the source's int arithmetic wraps where LuaJ's doubles convert.
    assert_eq!(out, [4, -2_147_482_648], "{:?}", runtime(&mut i).status());
}

/// The judgment class options read by callbacks kept in the result
/// runtime (values the lowering cannot represent: a division): 181 holds
/// only for class 1, and 180 only for a known class 0, though an unknown
/// class's field reads 0; under an unavailable view as under a ready one.
#[cfg(feature = "dev-tools")]
#[test]
fn a_result_runtime_reads_the_judgment_class() {
    let tables = "local ms = require(\"main_state\")\n\
        skin.value[2] = { id = \"r\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, \
            digit = 4, value = function() return (ms.option(181) and 2 or 0) / 1 end }\n\
        skin.value[3] = { id = \"q\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, \
            digit = 4, value = function() return (ms.option(180) and 2 or 0) / 1 end }";
    let dsts = "{ id = \"r\", dst = { { x = 0, y = 120, w = 4, h = 8 } } },\n\
        { id = \"q\", dst = { { x = 0, y = 140, w = 4, h = 8 } } },";
    let d = common::result::sheet();
    common::write(
        d.path(),
        "s.luaskin",
        common::result::graph_lua(tables, dsts).as_bytes(),
    );
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let facts = common::result::facts(None);
    let LuaOutcome::Imported(mut i) = h
        .import_runtime(
            &Config::defaults(h.header()),
            &facts,
            &cancel,
            FrameBudget::Unlimited,
        )
        .unwrap()
    else {
        panic!()
    };
    let n = runtime(&mut i).outputs();
    assert_eq!(n, 2, "both kept in the runtime");
    for (valid, class, class_valid, want) in [
        (1, 1, 1, [2, 0]),
        (1, 3, 1, [0, 0]),
        (1, 0, 1, [0, 2]),
        (1, 0, 0, [0, 0]),
        (0, 1, 1, [2, 0]),
        (0, 0, 1, [0, 2]),
    ] {
        let mut f = vec![0; RESULT.fields.len() + 2 * n];
        for (name, v) in [
            ("result.valid", valid),
            ("ex_score", 9),
            ("chart.judge_class", class),
            ("chart.judge_class_valid", class_valid),
        ] {
            let (slot, _) = RESULT.field(name).unwrap();
            f[usize::from(slot)] = v;
        }
        runtime(&mut i).frame(&mut f, &[]);
        let out: Vec<i32> = f[RESULT.fields.len()..]
            .iter()
            .step_by(2)
            .copied()
            .collect();
        assert_eq!(
            out,
            want,
            "valid {valid}, class {class} ({class_valid}): {:?}",
            runtime(&mut i).status()
        );
    }
}

/// A runtime's permit returns when the runtime is dropped, on the thread
/// that drops it, after the VM: when the VM is destroyed the permit is
/// still out.
#[cfg(feature = "dev-tools")]
#[test]
fn a_dropped_runtime_returns_its_permit() {
    let pool = Pool::new(1);
    let i = import(
        &entry(
            "",
            &["function() return ms.number(77) / 2 end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let mut rt = i.runtime.unwrap();
    rt.attach_permit(pool.take().unwrap()).unwrap();
    assert_eq!(pool.free(), 0);
    let (tx, rx) = std::sync::mpsc::channel();
    let seen = pool.clone();
    rt.on_vm_drop(move || tx.send(seen.free()).unwrap());
    std::thread::spawn(move || drop(rt)).join().unwrap();
    assert_eq!(rx.try_recv(), Ok(0), "the permit was out at the VM's end");
    assert_eq!((pool.free(), pool.releases()), (1, 1));
}

/// A runtime holds one permit: a second is refused and handed back, and
/// the first stays out until the runtime is dropped.
#[test]
fn a_runtime_holds_one_permit() {
    let pool = Pool::new(2);
    let i = import(
        &entry(
            "",
            &["function() return ms.number(77) / 2 end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let mut rt = i.runtime.unwrap();
    rt.attach_permit(pool.take().unwrap()).unwrap();
    let second = rt.attach_permit(pool.take().unwrap()).unwrap_err();
    assert_eq!(pool.free(), 0);
    drop(second);
    assert_eq!((pool.free(), pool.releases()), (1, 1));
    drop(rt);
    assert_eq!((pool.free(), pool.releases()), (2, 2));
}

/// C8: a panic in a host function stops the runtime, even under a `pcall`;
/// every slot is its constant from then on and frames keep running.
// Covers: T09
#[cfg(feature = "dev-tools")]
#[test]
fn a_host_panic_stops_the_runtime() {
    let mut i = import(
        &entry(
            "",
            &[
                "function() pcall(function() return ms.number(77) end) return 3 end",
                "function() return ms.number(77) / 2 end",
            ],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [3, i32::MIN / 2]);
    skin_beatoraja::lua::vm_hooks::panic_next_host_call();
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(runtime(&mut i).stopped(), Some(Stopped::Panic));
    assert_eq!(outputs(&f), [0, 0]);
    assert!(runtime(&mut i).notes().stops.panic);
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [0, 0]);
    assert!(
        runtime(&mut i)
            .status()
            .iter()
            .all(|s| *s == CallStatus::Stopped)
    );
}

/// C8: a frame whose time budget runs out part way (driven here, as a
/// loaded machine's clock may) gives the call in progress and every later
/// one the budget's constant, the earlier ones keeping their results; the
/// next frame runs every call again.
#[cfg(feature = "dev-tools")]
#[test]
fn a_budget_spent_part_way_gives_the_rest_their_constant() {
    let mut i = import(
        &entry(
            "",
            &[
                "function() return 3 + ms.number(77) / 1 * 0 end",
                "function() return 4 + ms.number(77) / 1 * 0 end",
                "function() return 5 + ms.number(77) / 1 * 0 end",
            ],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).expire_frame_at(Some(1));
    runtime(&mut i).frame(&mut f, &[]);
    runtime(&mut i).expire_frame_at(None);
    assert_eq!(
        runtime(&mut i).status(),
        [CallStatus::Ok, CallStatus::Budget, CallStatus::Budget]
    );
    assert_eq!(outputs(&f), [3, 0, 0]);
    let mut f = fields(n, &[("cursor.chart", 1)]);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [3, 4, 5]);
}

/// O6: two callbacks defined on one line are two sites: each one's error
/// is kept.
#[cfg(feature = "dev-tools")]
#[test]
fn two_callbacks_on_one_line_are_two_sites() {
    let mut i = import(
        &entry(
            "local k = 0\nlocal e1, e2 = function() k = k + 1 error(\"a\") end, function() k = k + 1 error(\"b\") end",
            &["e1", "e2"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let n = runtime(&mut i).outputs();
    assert_eq!(n, 2);
    runtime(&mut i).frame(&mut fields(n, &[]), &[]);
    let notes = runtime(&mut i).notes().list;
    let errors = notes
        .iter()
        .filter(|n| matches!(n, RuntimeNote::CallbackError { .. }))
        .count();
    assert_eq!(errors, 2, "{notes:?}");
}

/// s7-06f-design.md F6: on a screen's runtime `main_state.offset` reads
/// live state: the callback calling it raises, as every unbridged host read
/// does there, where the import's configured pass answers it.
#[cfg(feature = "dev-tools")]
#[test]
fn the_runtime_refuses_an_offset_read() {
    let mut i = import(
        &entry(
            "",
            &["function() return ms.offset(71).w + 1 end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    let routed = i
        .callbacks
        .iter()
        .filter(|d| **d == Disposition::Runtime)
        .count();
    assert_eq!(routed, 1, "{:?}", i.callbacks);
    let n = runtime(&mut i).outputs();
    let mut f = fields(n, &[]);
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(runtime(&mut i).status()[0], CallStatus::Error);
}

/// Number 27 through the kept VM on selection's production sequence: the
/// frame prepared with the application's readouts at 3 725 999 ms of
/// uptime, the runtime run over that state, then the build, which draws
/// the callback's 1 (the uptime's whole hours); 7 200 000 ms gives 2
/// (docs/stage3.md S10-09e, S7-07).
#[cfg(feature = "dev-tools")]
#[test]
fn the_runtime_reads_number_27_from_the_prepared_frame() {
    let (_d, mut i) = import_in(
        &entry(
            "",
            &["function() return ms.number(27) / 1 end"],
            "function() return true end",
        ),
        FrameBudget::Unlimited,
    );
    assert_eq!(
        i.callbacks
            .iter()
            .filter(|d| **d == Disposition::Runtime)
            .count(),
        1,
        "{:?}",
        i.callbacks
    );
    let mut rt = i.runtime.take().expect("a runtime");
    let mut s = common::selection::Sel::new(i.imported.skin);
    s.view(&common::selection::view(
        vec![common::selection::chart("a")],
        Some(0),
        None,
        None,
    ));
    for (uptime_us, want) in [(3_725_999_000, "1"), (7_200_000_000, "2")] {
        s.app = skin_model::AppReadouts {
            uptime_us,
            ..skin_model::AppReadouts::LAUNCH
        };
        s.skin
            .prepare_selection_frame(&mut s.sel, bms_model::TimeUs(0), &s.timers, &s.app)
            .unwrap();
        let (fields, timers) = s.sel.runtime_parts();
        rt.frame(fields, timers);
        assert_eq!(s.digits(0).trim_start_matches('0'), want, "{uptime_us}");
    }
}

/// Number 27 through the kept VM on the result's production sequence: a
/// callback no expression represents (a division) is routed to the
/// runtime; the frame prepared with the application's readouts, the
/// runtime run over that state, then the build of the same frame draws
/// the callback's whole hours, following each frame's readouts.
#[cfg(feature = "dev-tools")]
#[test]
fn a_result_runtime_reads_number_27_from_the_prepared_frame() {
    let tables = "local ms = require(\"main_state\")\n\
        skin.value[2] = { id = \"r\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, \
            digit = 4, value = function() return ms.number(27) / 1 end }";
    let dsts = "{ id = \"r\", dst = { { x = 0, y = 120, w = 4, h = 8 } } },";
    let d = common::result::sheet();
    common::write(
        d.path(),
        "s.luaskin",
        common::result::graph_lua(tables, dsts).as_bytes(),
    );
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let facts = common::result::facts(None);
    let LuaOutcome::Imported(mut i) = h
        .import_runtime(
            &Config::defaults(h.header()),
            &facts,
            &cancel,
            FrameBudget::Unlimited,
        )
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        i.callbacks
            .iter()
            .filter(|d| **d == Disposition::Runtime)
            .count(),
        1,
        "{:?}",
        i.callbacks
    );
    let mut rt = i.runtime.take().expect("a runtime");
    let mut r = common::result::Res::new(i.imported.skin);
    r.view(&common::result::ready(
        1_000,
        true,
        skin_model::BestView::Unavailable,
    ));
    let top = 1_080.0 - 120.0 - 8.0;
    for (k, (uptime_us, want)) in [(3_725_999_000, "1"), (7_200_000_000, "2")]
        .into_iter()
        .enumerate()
    {
        let ms = i64::try_from(k).unwrap() * 16;
        r.app = skin_model::AppReadouts {
            uptime_us,
            ..skin_model::AppReadouts::LAUNCH
        };
        r.skin
            .prepare_result_frame(
                &mut r.res,
                bms_model::TimeUs(ms * 1_000),
                &r.timers,
                &r.app,
                &[0; 4],
            )
            .unwrap();
        let (fields, timers) = r.res.runtime_parts();
        rt.frame(fields, timers);
        assert_eq!(rt.status()[0], CallStatus::Ok, "{uptime_us}");
        assert_eq!(
            r.digits(ms, top).trim_start_matches('0'),
            want,
            "{uptime_us}"
        );
    }
}

/// A result skin of [`common::result::graph_lua`] with `tables` after its
/// numbers and one `dot` destination per `draws` entry, each on its own
/// line, drawn by it.
#[cfg(feature = "dev-tools")]
fn result_entry(tables: &str, draws: &[&str]) -> String {
    let dsts: String = draws
        .iter()
        .map(|d| {
            format!(
                "{{ id = \"dot\", dst = {{ {{ x = 0, y = 0, w = 8, h = 8 }} }}, draw = {d} }},\n"
            )
        })
        .collect();
    common::result::graph_lua(
        &format!("local ms = require(\"main_state\")\n{tables}"),
        &dsts,
    )
}

/// `text` imported as `s.luaskin` into the result slot over the result
/// fixtures' sheet, its VM kept for the runtime, with `files` beside it.
#[cfg(feature = "dev-tools")]
fn import_result_runtime(text: &[u8], files: &[(&str, &[u8])], budget: FrameBudget) -> LuaImported {
    let d = common::result::sheet();
    for (name, body) in files {
        common::write(d.path(), name, body);
    }
    common::write(d.path(), "s.luaskin", text);
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    match h
        .import_runtime(
            &Config::defaults(h.header()),
            &common::result::facts(None),
            &cancel,
            budget,
        )
        .unwrap()
    {
        LuaOutcome::Imported(i) => i,
        LuaOutcome::Pending(p) => panic!("{p:?}"),
    }
}

/// One frame of `i`'s runtime over a result state whose fields are 0.
#[cfg(feature = "dev-tools")]
fn result_frame(i: &mut LuaImported) {
    let n = runtime(i).outputs();
    let mut f = vec![0; RESULT.fields.len() + 2 * n];
    let timers = vec![0; RESULT.timers.len()];
    runtime(i).frame(&mut f, &timers);
}

/// The line and column (characters, from 1) where `needle` starts in
/// `text`, its lines ended by `\n`.
#[cfg(feature = "dev-tools")]
fn place(text: &str, needle: &str) -> (u32, u32) {
    assert_eq!(text.matches(needle).count(), 1, "{needle:?} once");
    let at = text.find(needle).unwrap();
    let before = &text[..at];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().unwrap().chars().count() + 1;
    (u32::try_from(line).unwrap(), u32::try_from(col).unwrap())
}

/// A note's kind and its place, file, line and column.
#[cfg(feature = "dev-tools")]
type Located = (String, Option<(String, u32, u32)>);

/// Each note's kind and where it was, in the book's order.
#[cfg(feature = "dev-tools")]
fn located(notes: &[RuntimeNote]) -> Vec<Located> {
    let at = |a: &skin_beatoraja::lua::runtime::SiteAt| (a.file.to_string(), a.line, a.col);
    notes
        .iter()
        .map(|n| match n {
            RuntimeNote::CallbackError { at: a } => ("error".to_owned(), Some(at(a))),
            RuntimeNote::ImportOnly { at: a } => ("import-only".to_owned(), a.as_ref().map(at)),
            RuntimeNote::Absent {
                api,
                id,
                gave,
                at: a,
            } => (format!("{api} {id} {gave:?}"), a.as_ref().map(at)),
        })
        .collect()
}

/// An id the runtime does not answer is noted once per API and id, with
/// what the skin read in its place (a number, false, the empty text), at
/// its first reader in call order; a second reader of the same id adds
/// nothing, and a later reader of other ids is named for those.
#[cfg(feature = "dev-tools")]
#[test]
fn an_unanswered_id_is_named_once_at_its_first_reader() {
    let a = "function() n = n + 1 return ms.number(300) > 0 end";
    let b = "function() n = n + 2 return ms.number(300) > 0 end";
    let c = "function() n = n + 3 local o = ms.option(901) local t = ms.text(9001) \
             return o or t == \"\" end";
    let text = result_entry("local n = 0", &[a, b, c]);
    let mut i = import_result_runtime(text.as_bytes(), &[], FrameBudget::Unlimited);
    assert_eq!(runtime(&mut i).outputs(), 3);
    result_frame(&mut i);
    let at = |s: &str| {
        let (l, c) = place(&text, s);
        Some(("s.luaskin".to_owned(), l, c))
    };
    assert_eq!(
        located(&runtime(&mut i).notes().list),
        [
            (format!("number 300 {:?}", Gave::Int(i32::MIN)), at(a)),
            (format!("option 901 {:?}", Gave::False), at(c)),
            (format!("text 9001 {:?}", Gave::EmptyText), at(c)),
        ]
    );
}

/// A callback is located at its constructor's first token, whatever its
/// form: an expression whose `(` is on a later line, a `local function`
/// split over lines, a function statement on a dotted name and a method;
/// two callbacks on one line by their columns in characters, after a
/// string of multi-byte characters.
#[cfg(feature = "dev-tools")]
#[test]
fn locations_follow_the_constructors_first_token() {
    let tables = "local n, M = 0, {}\n\
        local e1 = function\n  ()\n  n = n + 1 error(\"x1\") end\n\
        local\nfunction e2() n = n + 1 error(\"x2\") end\n\
        function M.e3() n = n + 1 error(\"x3\") end\n\
        function M:e4() n = n + 1 error(\"x4\") end\n\
        local s = \"譜面\" local e5, e6 = function() n = n + 1 error(\"x5\") end, \
        function() n = n + 1 error(\"x6\") end";
    let text = result_entry(tables, &["e1", "e2", "M.e3", "M.e4", "e5", "e6"]);
    let mut i = import_result_runtime(text.as_bytes(), &[], FrameBudget::Unlimited);
    assert_eq!(runtime(&mut i).outputs(), 6);
    result_frame(&mut i);
    let want: Vec<Located> = [
        "function\n  ()",
        "local\nfunction e2",
        "function M.e3",
        "function M:e4",
        "function() n = n + 1 error(\"x5\")",
        "function() n = n + 1 error(\"x6\")",
    ]
    .iter()
    .map(|s| {
        let (l, c) = place(&text, s);
        ("error".to_owned(), Some(("s.luaskin".to_owned(), l, c)))
    })
    .collect();
    assert_eq!(located(&runtime(&mut i).notes().list), want);
}

/// The same callback is at the same line and column whatever the file's
/// line ends: `\n`, `\r\n`, `\r` or `\n\r`. A Lua file that starts with a
/// byte order mark is refused as Lua's own loader refuses it, so no note
/// is ever located in one.
#[cfg(feature = "dev-tools")]
#[test]
fn newline_variants_give_one_location() {
    let parts = "\u{feff}local k = 0 return { e = function() k = k + 1 error(\"x\") end }\n";
    let text = result_entry("local parts = require(\"parts\")", &["parts.e"]);
    let d = common::result::sheet();
    common::write(d.path(), "parts.lua", parts.as_bytes());
    common::write(d.path(), "s.luaskin", text.as_bytes());
    let cancel = Cancel::new();
    let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
    let refused = h.import_runtime(
        &Config::defaults(h.header()),
        &common::result::facts(None),
        &cancel,
        FrameBudget::Unlimited,
    );
    assert!(
        matches!(
            &refused,
            Err(skin_beatoraja::ImportError::Lua {
                at: Some(at),
                why: skin_beatoraja::lua::LuaWhy::Syntax,
            }) if at.file == "parts.lua" && at.line == 1
        ),
        "{refused:?}"
    );
    line_ends_give_one_location();
}

#[cfg(feature = "dev-tools")]
fn line_ends_give_one_location() {
    let text = result_entry(
        "local n = 0\nlocal e = function() n = n + 1 error(\"x\") end",
        &["e"],
    );
    let (l, c) = place(&text, "function() n = n + 1");
    for end in ["\n", "\r\n", "\r", "\n\r"] {
        let mut i = import_result_runtime(
            text.replace('\n', end).as_bytes(),
            &[],
            FrameBudget::Unlimited,
        );
        assert_eq!(runtime(&mut i).outputs(), 1, "{end:?}");
        result_frame(&mut i);
        assert_eq!(
            located(&runtime(&mut i).notes().list),
            [("error".to_owned(), Some(("s.luaskin".to_owned(), l, c)))],
            "{end:?}"
        );
    }
}

/// An import-only capability called at runtime is noted at the callback
/// that called it, beside that call's error at the same place; the
/// callback's file is the module that defines it.
#[cfg(feature = "dev-tools")]
#[test]
fn an_import_only_call_is_located() {
    let parts = "local k = 0\nlocal M = {}\n\
        M.io = function() k = k + 1 return skin_config.get_path(\"s.png\") ~= nil end\n\
        return M\n";
    let text = result_entry("local parts = require(\"parts\")", &["parts.io"]);
    let mut i = import_result_runtime(
        text.as_bytes(),
        &[("parts.lua", parts.as_bytes())],
        FrameBudget::Unlimited,
    );
    assert_eq!(runtime(&mut i).outputs(), 1);
    result_frame(&mut i);
    let (l, c) = place(parts, "function() k = k + 1");
    let at = Some(("parts.lua".to_owned(), l, c));
    assert_eq!(
        located(&runtime(&mut i).notes().list),
        [
            ("import-only".to_owned(), at.clone()),
            ("error".to_owned(), at)
        ]
    );
}

/// A runtime that has stopped records its stop in a book it is given
/// later, since it notes nothing more: a retained runtime that stopped in
/// one lifetime shows the stop in the next one's book. The control, a
/// runtime that never stopped, gives a fresh book no stop.
#[cfg(feature = "dev-tools")]
#[test]
fn a_stopped_runtime_reports_its_stop_in_a_new_book() {
    use skin_beatoraja::lua::runtime::NoteBook;
    let looping = result_entry(
        "local n = 0",
        &["function() n = n + 1 while true do end end"],
    );
    let mut i = import_result_runtime(looping.as_bytes(), &[], FrameBudget::Unlimited);
    assert_eq!(runtime(&mut i).outputs(), 1);
    let mut frames = 0;
    while runtime(&mut i).stopped().is_none() && frames < 10 {
        result_frame(&mut i);
        frames += 1;
    }
    assert_eq!(runtime(&mut i).stopped(), Some(Stopped::Budget));
    assert!(runtime(&mut i).notes().stops.budget);
    let fresh = NoteBook::new();
    runtime(&mut i).use_notes(&fresh);
    result_frame(&mut i);
    let held = fresh.notes();
    assert!(held.stops.budget, "{held:?}");
    assert!(held.list.is_empty() && held.complete(), "{held:?}");
    // The control: an erroring runtime never stops.
    let raising = result_entry("local n = 0", &["function() n = n + 1 error(\"x\") end"]);
    let mut j = import_result_runtime(raising.as_bytes(), &[], FrameBudget::Unlimited);
    result_frame(&mut j);
    let fresh = NoteBook::new();
    runtime(&mut j).use_notes(&fresh);
    result_frame(&mut j);
    let held = fresh.notes();
    assert_eq!(held.stops, skin_beatoraja::lua::runtime::Stops::default());
    assert_eq!(held.list.len(), 1, "{held:?}");
}

/// A stop after the book is full is kept: the stops are apart from the
/// capped notes. The book keeps the first `MAX_NOTES` notes and counts the
/// occurrences past them. The control stops before the cap: every note
/// kept, nothing counted, the stop kept too.
#[cfg(feature = "dev-tools")]
#[test]
fn a_stop_after_a_full_book_is_kept() {
    let cap = skin_beatoraja::limits::MAX_NOTES;
    for (after, kept, dropped) in [(cap + 4, cap, 4), (5, 5, 0)] {
        let draw = format!(
            "function() c = c + 1 if c > {after} then while true do end end \
             return ms.number(100000 + c) > 0 end"
        );
        let text = result_entry("local c = 0", &[&draw]);
        let mut i = import_result_runtime(text.as_bytes(), &[], FrameBudget::Unlimited);
        assert_eq!(runtime(&mut i).outputs(), 1);
        let mut frames = 0;
        while runtime(&mut i).stopped().is_none() && frames < cap + 100 {
            result_frame(&mut i);
            frames += 1;
        }
        assert_eq!(runtime(&mut i).stopped(), Some(Stopped::Budget));
        let held = runtime(&mut i).notes();
        assert_eq!(held.list.len(), kept);
        assert_eq!(held.dropped, dropped);
        assert_eq!(held.complete(), dropped == 0);
        assert!(held.stops.budget, "{:?}", held.stops);
    }
}

/// C10: callbacks on the kept VM read the player's totals as the fields
/// the view filled: number 30 the plays, 19 the play time's seconds and
/// 333 PERFECT to BAD, on any row, none of them absent.
#[cfg(feature = "dev-tools")]
#[test]
fn the_kept_vm_reads_the_player_totals() {
    let mut i = import(
        &entry(
            "local req = require",
            &[
                "function() return ms.number(30) / 1 end",
                "function() return ms.number(19) / 1 end",
                "function() return ms.number(333) / 1 end",
            ],
            "function() return ms.number(30) / 1 > 0 end",
        ),
        FrameBudget::Unlimited,
    );
    let routed = i
        .callbacks
        .iter()
        .filter(|d| **d == Disposition::Runtime)
        .count();
    assert_eq!(routed, 4, "{:?}", i.callbacks);
    let n = runtime(&mut i).outputs();
    let mut f = fields(
        n,
        &[
            ("player.plays", 7),
            ("player.time_s", 45),
            ("player.notes", 1_010),
        ],
    );
    runtime(&mut i).frame(&mut f, &[]);
    // No row is a chart here: the numbers are read all the same, and the
    // draw, behind op 2, is skipped.
    let st = runtime(&mut i).status().to_vec();
    assert_eq!(outputs(&f), [7, 45, 1_010, 0], "{st:?}");
    assert_eq!(st[..3], [CallStatus::Ok; 3]);
    // On a chart row, the draw reads 30 too.
    let mut f = fields(
        n,
        &[
            ("player.plays", 7),
            ("cursor.chart", 1),
            ("selected.played", 1),
        ],
    );
    runtime(&mut i).frame(&mut f, &[]);
    assert_eq!(outputs(&f), [7, 0, 0, 1]);
    let notes = runtime(&mut i).notes().list;
    assert!(
        !notes
            .iter()
            .any(|n| matches!(n, RuntimeNote::Absent { .. })),
        "{notes:?}"
    );
}

/// The BGA settings the runtime tests run under, each with whether it
/// shows the BGA.
#[cfg(feature = "dev-tools")]
fn bga_settings() -> [(skin_beatoraja::Bga, bool); 4] {
    use skin_beatoraja::Bga;
    use skin_beatoraja::BgaMode::{Autoplay, Off, On};
    [
        (
            Bga {
                mode: On,
                autoplay: false,
                ..Bga::default()
            },
            true,
        ),
        (
            Bga {
                mode: Off,
                autoplay: true,
                ..Bga::default()
            },
            false,
        ),
        (
            Bga {
                mode: Autoplay,
                autoplay: true,
                ..Bga::default()
            },
            true,
        ),
        (
            Bga {
                mode: Autoplay,
                autoplay: false,
                ..Bga::default()
            },
            false,
        ),
    ]
}

/// A selection skin's runtime and its configured pass read options 40
/// and 41 from the BGA setting, autoplay or not, and 171 and 170 from the
/// cursor chart's BGA flag (`selected.bga`), neither off a chart row.
#[cfg(feature = "dev-tools")]
#[test]
fn a_selection_runtime_reads_the_bga_setting() {
    let text = entry(
        "local shown = ms.option(41) and not ms.option(40)",
        &[
            "function() return (ms.option(41) and 2 or 0) / 1 end",
            "function() return (ms.option(40) and 2 or 0) / 1 end",
            "function() return (shown and 3 or 1) / 1 end",
            "function() return (ms.option(171) and 2 or 0) / 1 end",
            "function() return (ms.option(170) and 2 or 0) / 1 end",
        ],
        "nil",
    );
    for (bga, shown) in bga_settings() {
        let at = format!("{:?} {}", bga.mode, bga.autoplay);
        let d = common::selection::folder("");
        common::write(d.path(), "s.luaskin", text.as_bytes());
        let cancel = Cancel::new();
        let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
        let facts = ImportFacts::unavailable(ScreenKind::Selection);
        let config = Config {
            bga,
            ..Config::defaults(h.header())
        };
        let LuaOutcome::Imported(mut i) = h
            .import_runtime(&config, &facts, &cancel, FrameBudget::Unlimited)
            .unwrap()
        else {
            panic!("{at}")
        };
        let n = runtime(&mut i).outputs();
        assert_eq!(n, 5, "{at}: {:?}", i.callbacks);
        let setting = if shown { [2, 0, 3] } else { [0, 2, 1] };
        for (chart, flag, chart_want) in [(1, 1, [2, 0]), (1, 0, [0, 2]), (0, 0, [0, 0])] {
            let mut f = fields(n, &[("cursor.chart", chart), ("selected.bga", flag)]);
            runtime(&mut i).frame(&mut f, &[]);
            let want: Vec<i32> = setting.iter().chain(&chart_want).copied().collect();
            assert_eq!(
                outputs(&f),
                want,
                "{at}, chart {chart} BGA {flag}: {:?}",
                runtime(&mut i).status()
            );
        }
    }
}

/// A result skin's runtime reads options 40 and 41 from the BGA setting.
#[cfg(feature = "dev-tools")]
#[test]
fn a_result_runtime_reads_the_bga_setting() {
    let tables = "local ms = require(\"main_state\")\n\
        skin.value[2] = { id = \"r\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, \
            digit = 4, value = function() return (ms.option(41) and 2 or 0) / 1 end }\n\
        skin.value[3] = { id = \"q\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, \
            digit = 4, value = function() return (ms.option(40) and 2 or 0) / 1 end }";
    let dsts = "{ id = \"r\", dst = { { x = 0, y = 120, w = 4, h = 8 } } },\n\
        { id = \"q\", dst = { { x = 0, y = 140, w = 4, h = 8 } } },";
    for (bga, shown) in bga_settings() {
        let at = format!("{:?} {}", bga.mode, bga.autoplay);
        let d = common::result::sheet();
        common::write(
            d.path(),
            "s.luaskin",
            common::result::graph_lua(tables, dsts).as_bytes(),
        );
        let cancel = Cancel::new();
        let h = read_lua_header(d.path(), "s.luaskin", &cancel).unwrap();
        let facts = common::result::facts(None);
        let config = Config {
            bga,
            ..Config::defaults(h.header())
        };
        let LuaOutcome::Imported(mut i) = h
            .import_runtime(&config, &facts, &cancel, FrameBudget::Unlimited)
            .unwrap()
        else {
            panic!("{at}")
        };
        let n = runtime(&mut i).outputs();
        assert_eq!(n, 2, "{at}");
        let mut f = vec![0; RESULT.fields.len() + 2 * n];
        runtime(&mut i).frame(&mut f, &[]);
        let out: Vec<i32> = f[RESULT.fields.len()..]
            .iter()
            .step_by(2)
            .copied()
            .collect();
        let want = if shown { [2, 0] } else { [0, 2] };
        assert_eq!(out, want, "{at}: {:?}", runtime(&mut i).status());
    }
}

/// A Lua selection skin over the selection fixtures' sheet and font whose
/// `dot` image is drawn once per entry of `draws`, by that `draw` callback,
/// the `k`th at [`draw_at`]`(k)`.
fn draws_skin(prelude: &str, draws: &[String]) -> String {
    let dsts: String = draws
        .iter()
        .enumerate()
        .map(|(k, d)| {
            let (x, y) = draw_at(k);
            format!("{{ id = \"dot\", draw = {d}, dst = {{ {{ x = {x}, y = {y}, w = 8, h = 8 }} }} }},\n")
        })
        .collect();
    entry(prelude, &[], "nil").replace(
        "return skin\n",
        &format!(
            "for _, d in ipairs({{ {dsts} }}) do skin.destination[#skin.destination + 1] = d end\n\
             return skin\n"
        ),
    )
}

/// Where [`draws_skin`] places its `k`th draw: rows of 80 from
/// `(1000, 0)`, 10 apart across and 20 down, clear of the song list and
/// of each other however the build orients `y`.
fn draw_at(k: usize) -> (u16, u16) {
    let (row, col) = (
        u16::try_from(k / 80).unwrap(),
        u16::try_from(k % 80).unwrap(),
    );
    (1000 + 10 * col, 20 * row)
}

/// Which of `n` draws of [`draws_skin`] the frame at 0 drew.
fn drawn_of(s: &mut common::selection::Sel, n: usize) -> Vec<bool> {
    let rects: Vec<[f32; 4]> = s.drawn(0).into_iter().map(|(_, r)| r).collect();
    (0..n)
        .map(|k| {
            let (x, y) = draw_at(k);
            let (x, y) = (f32::from(x), f32::from(y));
            rects.iter().any(|r| {
                (r[0] - x).abs() < 0.5
                    && ((r[1] - y).abs() < 0.5 || (r[1] - (1072.0 - y)).abs() < 0.5)
            })
        })
        .collect()
}

/// The selection settings in Classic, or in Floating with green 300.
#[cfg(feature = "dev-tools")]
fn speed_settings(floating: bool) -> skin_model::SelectionSettings {
    skin_model::SelectionSettings {
        display_offset_ms: 0,
        system_volume: skin_model::VolumeReading::of_gain(1.0),
        key_volume: skin_model::VolumeReading::of_gain(1.0),
        background_volume: skin_model::VolumeReading::of_gain(1.0),
        speed: if floating {
            skin_model::SpeedView::Floating {
                reference: skin_model::SpeedReference::Start,
                green: 300,
            }
        } else {
            skin_model::SpeedView::Classic
        },
        order: skin_model::SelectionOrder::Title,
        gauge: None,
        covers_on: [false; 3],
        gauge_shift: skin_model::GaugeShift::Close,
        gauge_shift_floor: skin_model::ShiftFloor::Normal,
        assignment: None,
        bga: Default::default(),
        lane_option: 0,
        assist: bms_model::AssistOptions::NONE,
    }
}

/// The selected chart's record and facts, the cursor's row and the speed
/// setting in each state a selection read can see, by name: no record,
/// played with no best, a best of no plays and 0 EX, a best played, then
/// "everything", a played best with its play's counts, the chart's
/// summary and song information and Floating, where every unavailable
/// number but a folder's charts (300) is available; a folder row, where
/// only that one is; and no row, where none is.
fn record_states() -> Vec<(&'static str, skin_model::SelectionView, bool)> {
    use common::selection::{best, chart, folder_row, summary, view};
    let chart_with = |score| {
        view(
            vec![skin_model::RowView {
                score,
                ..chart("a")
            }],
            Some(0),
            Some(200),
            Some(summary(90, 10, 125, 150, 180)),
        )
    };
    let mut everything = chart_with(best(150, 4, 7));
    let c = everything.selected.as_mut().unwrap();
    c.labels.level_value = 12;
    c.clears = 3;
    let per = |perfect, great, good| rules::PerJudgment {
        perfect,
        great,
        good,
        bad: 2,
        poor: 2,
    };
    c.best = Some(skin_model::SelectedBest {
        max_combo: 40,
        play: skin_model::BestPlay {
            tally: eval::Tally {
                counts: per(60, 30, 6),
                ex_score: 150,
                bp: 4,
                max_combo: 40,
                early: per(30, 15, 3),
                late: per(30, 15, 3),
                ..eval::Tally::default()
            },
            notes: 100,
        },
    });
    c.info = Some(skin_model::SelectedInfo {
        key_taps: 80,
        key_longs: 5,
        scratch_taps: 10,
        scratch_longs: 5,
        density_peak: 12,
        density_end: 7,
        density_end_hundredths: 25,
        density_average: 6,
        density_average_hundredths: 50,
        total: 300,
        main_bpm: Some(150),
    });
    vec![
        (
            "no record",
            chart_with(skin_model::RowScore::Unplayed),
            false,
        ),
        (
            "played, no best",
            chart_with(skin_model::RowScore::NoBest {
                plays: 3,
                lamp: None,
            }),
            false,
        ),
        ("a best of no plays", chart_with(best(0, 0, 0)), false),
        ("a best played", chart_with(best(150, 4, 7)), false),
        ("everything", everything, true),
        (
            "a folder row",
            view(vec![folder_row("f", 2)], Some(0), None, None),
            false,
        ),
        ("no row", view(Vec::new(), None, None, None), false),
    ]
}

/// The source's value of each selection number that can be unavailable,
/// with no score data, no song data or no folder under the cursor
/// (`IntegerPropertyFactory.java` at `0.8.9`, `IPF`; `ScoreDataProperty.java`,
/// `SDP`): the oracle the absent reads are held to, apart from the
/// profile's table.
#[cfg(feature = "dev-tools")]
const SOURCE_ABSENT: [(i32, i32); 57] = {
    const MIN: i32 = i32::MIN;
    [
        // The current EX score (`IPF:606-616`); the best score, never set
        // on selection (`IPF:618-625`, `SDP:15`, `:155-156`).
        (71, MIN),
        (101, MIN),
        (171, MIN),
        (150, 0),
        // The best's BP (`IPF:644-657`).
        (76, MIN),
        (177, MIN),
        // Plays, clears, fails (`IPF:133-153`); the best max combo
        // (`IPF:627-642`).
        (77, MIN),
        (78, MIN),
        (79, MIN),
        (75, MIN),
        (105, MIN),
        (174, MIN),
        // The score's counts and their percent (`IPF:500-511`).
        (80, MIN),
        (81, MIN),
        (82, MIN),
        (83, MIN),
        (84, MIN),
        (85, MIN),
        (86, MIN),
        (87, MIN),
        (88, MIN),
        (89, MIN),
        // The largest EX score (`IPF:127-129`).
        (72, 0),
        // The chart's notes, BPMs, length and level (`IPF:154-166`,
        // `:473-478`, `:562-584`).
        (74, MIN),
        (106, MIN),
        (90, MIN),
        (91, MIN),
        (1163, MIN),
        (1164, MIN),
        (45, MIN),
        (46, MIN),
        (47, MIN),
        (48, MIN),
        (49, MIN),
        (96, MIN),
        // The score rates (`IPF:176-181`, `:187-188`, `:200-201`); the EX
        // score to the next rank of no score (`SDP:64-67`, `:94`,
        // `:100-109`).
        (102, MIN),
        (115, MIN),
        (155, MIN),
        (103, MIN),
        (116, MIN),
        (156, MIN),
        (154, 0),
        // A folder's charts (`IPF:1486-1507`).
        (300, MIN),
        // The song information (`IPF:167-173`, `:319-395`).
        (350, MIN),
        (351, MIN),
        (352, MIN),
        (353, MIN),
        (360, MIN),
        (361, MIN),
        (362, MIN),
        (363, MIN),
        (364, MIN),
        (365, MIN),
        (368, MIN),
        (92, MIN),
        // The duration and its green number (`IPF:292-318`).
        (312, MIN),
        (313, MIN),
    ]
};

/// Every selection number that can be unavailable, each read three ways,
/// `< 0`, `>= 0` and against its source absent value, lowered and on the
/// runtime alike (the runtime twin of each draw writes a captured local,
/// which no expression represents), through the production path in every
/// state of [`record_states`]: the two agree, exactly one of the signs
/// holds, and the absent read is exact: with no row every one reads its
/// source value; on a folder row all but the folder's charts do; with
/// everything only the folder's charts do.
// Source: SF-020
#[cfg(feature = "dev-tools")]
#[test]
fn a_lowered_selection_read_agrees_with_the_runtime_in_every_record_state() {
    let is_absent = |a: i32| {
        if a == i32::MIN {
            "< -2147483647".to_owned()
        } else {
            format!("== {a}")
        }
    };
    let cmps = |a: i32| ["< 0".to_owned(), ">= 0".to_owned(), is_absent(a)];
    let mut draws = Vec::new();
    for (id, a) in SOURCE_ABSENT {
        for c in cmps(a) {
            draws.push(format!("function() return ms.number({id}) {c} end"));
            draws.push(format!("function() w = 0 return ms.number({id}) {c} end"));
        }
    }
    let (_d, mut i) = import_in(&draws_skin("local w = 0", &draws), FrameBudget::Unlimited);
    let count = |want: Disposition| i.callbacks.iter().filter(|d| **d == want).count();
    assert_eq!(
        count(Disposition::Lowered),
        draws.len() / 2,
        "{:?}",
        i.callbacks
    );
    assert_eq!(
        count(Disposition::Runtime),
        draws.len() / 2,
        "{:?}",
        i.callbacks
    );
    let mut rt = i.runtime.take().expect("a runtime");
    let mut s = common::selection::Sel::new(i.imported.skin);
    for (state, v, floating) in record_states() {
        s.view(&v);
        s.skin
            .update_selection_settings(&mut s.sel, &speed_settings(floating))
            .unwrap();
        s.skin
            .prepare_selection_frame(&mut s.sel, bms_model::TimeUs(0), &s.timers, &s.app)
            .unwrap();
        let (fields, timers) = s.sel.runtime_parts();
        rt.frame(fields, timers);
        let drawn = drawn_of(&mut s, draws.len());
        for (k, (id, a)) in SOURCE_ABSENT.into_iter().enumerate() {
            let read = |c: usize| {
                let (lowered, runtime) = (drawn[6 * k + 2 * c], drawn[6 * k + 2 * c + 1]);
                assert_eq!(
                    lowered,
                    runtime,
                    "{state}: number({id}) {}, lowered against runtime",
                    cmps(a)[c]
                );
                lowered
            };
            let (below, not_below, absent) = (read(0), read(1), read(2));
            assert_ne!(below, not_below, "{state}: number({id})");
            let want = match state {
                "no row" => Some(true),
                "a folder row" => Some(id != 300),
                "everything" => Some(id == 300),
                _ => None,
            };
            if let Some(want) = want {
                assert_eq!(absent, want, "{state}: number({id}) {}", is_absent(a));
            }
        }
    }
}

/// The largest EX score (72) reads the source's 0 while the selected chart
/// has no record, though its chart maximum (200) is known
/// (`IntegerPropertyFactory.java:126-128` at `0.8.9`): a number of `ref`
/// 72 draws one 0, and `number(72) == 0` draws, lowered and on the
/// runtime alike, where `number(72) == 200` does not; so with no chart
/// maximum (a chart that draws, or no summary or preset), on a folder row
/// and with no row, where the source has no score data either; once
/// played, with or without a best, each reads the chart's 200.
// Source: SF-020
#[cfg(feature = "dev-tools")]
#[test]
fn the_largest_ex_reads_zero_for_a_chart_with_no_record() {
    let draws = [
        "function() return ms.number(72) == 0 end",
        "function() w = 0 return ms.number(72) == 0 end",
        "function() return ms.number(72) == 200 end",
        "function() w = 0 return ms.number(72) == 200 end",
    ]
    .map(str::to_owned);
    let text = draws_skin("local w = 0", &draws)
        .replace(
            "skin.value = {  }",
            "skin.value = { { id = \"v0\", src = \"s\", x = 0, y = 32, w = 40, h = 8, \
             divx = 10, digit = 4, ref = 72 }, }",
        )
        .replace(
            "for _, d in ipairs(",
            "skin.destination[#skin.destination + 1] = { id = \"v0\", \
             dst = { { x = 0, y = 100, w = 4, h = 8 } } }\nfor _, d in ipairs(",
        );
    let (_d, mut i) = import_in(&text, FrameBudget::Unlimited);
    let count = |want: Disposition| i.callbacks.iter().filter(|d| **d == want).count();
    assert_eq!(
        (count(Disposition::Lowered), count(Disposition::Runtime)),
        (2, 2),
        "{:?}",
        i.callbacks
    );
    let mut rt = i.runtime.take().expect("a runtime");
    let mut s = common::selection::Sel::new(i.imported.skin);
    let mut states = record_states();
    let (_, mut no_maximum, floating) = states
        .iter()
        .find(|(s, _, _)| *s == "no record")
        .cloned()
        .unwrap();
    no_maximum.selected.as_mut().unwrap().max_ex = None;
    states.push(("no record, no maximum", no_maximum, floating));
    for (state, want, digits) in [
        ("no record", [true, true, false, false], "0"),
        ("no record, no maximum", [true, true, false, false], "0"),
        ("a folder row", [true, true, false, false], "0"),
        ("no row", [true, true, false, false], "0"),
        ("played, no best", [false, false, true, true], "200"),
        ("a best played", [false, false, true, true], "200"),
    ] {
        let (_, v, floating) = states.iter().find(|(s, _, _)| *s == state).unwrap();
        s.view(v);
        s.skin
            .update_selection_settings(&mut s.sel, &speed_settings(*floating))
            .unwrap();
        s.skin
            .prepare_selection_frame(&mut s.sel, bms_model::TimeUs(0), &s.timers, &s.app)
            .unwrap();
        let (fields, timers) = s.sel.runtime_parts();
        rt.frame(fields, timers);
        assert_eq!(drawn_of(&mut s, 4), want, "{state}");
        assert_eq!(s.digits(0), digits, "{state}");
    }
}

/// A selection skin shaped like the placeholders a skin draws for a chart
/// with no record: one image drawn while the plays (77) or the best EX
/// (150) is below 0, and one while either is above 0. Both lower; with no
/// record the plays read the source's `Integer.MIN_VALUE` and only the
/// placeholder draws; once played (with or without a best) only the
/// other; with a best of no plays and 0 EX neither.
#[test]
fn a_no_record_placeholder_draws_for_a_chart_with_no_record() {
    let read = "local plays = main_state.number(77) local score = main_state.number(150)";
    let draws = [
        format!("function() {read} return plays < 0 or score < 0 end"),
        format!("function() {read} return plays > 0 or score > 0 end"),
    ];
    let (_d, i) = import_in(
        &draws_skin("local main_state = require(\"main_state\")", &draws),
        FrameBudget::Unlimited,
    );
    assert_eq!(
        i.callbacks
            .iter()
            .filter(|d| **d == Disposition::Lowered)
            .count(),
        2,
        "{:?}",
        i.callbacks
    );
    assert!(i.runtime.is_none());
    let mut s = common::selection::Sel::new(i.imported.skin);
    let states = record_states();
    for (state, want) in [
        ("no record", [true, false]),
        ("played, no best", [false, true]),
        ("a best of no plays", [false, false]),
        ("a best played", [false, true]),
    ] {
        let (_, v, _) = states.iter().find(|(s, _, _)| *s == state).unwrap();
        s.view(v);
        assert_eq!(drawn_of(&mut s, 2), want, "{state}");
    }
}

/// The largest EX score (72) and the EX score to the next rank (154) read
/// the source's 0 where they are unavailable (`IntegerPropertyFactory.java:
/// 127-129`, `ScoreDataProperty.java:94-109` at `0.8.9`), where the plays
/// (77) read `Integer.MIN_VALUE`: lowered, on a folder row and with no
/// row 72's and 154's `== 0` draw and their `< 0` do not, and their values
/// draw a 0 each where 77's draws no digit.
// Source: SF-020
#[test]
fn absent_scores_read_zero_where_the_source_does() {
    let draws: Vec<String> = [72, 154]
        .iter()
        .flat_map(|id| {
            [
                format!("function() return ms.number({id}) == 0 end"),
                format!("function() return ms.number({id}) < 0 end"),
            ]
        })
        .collect();
    let values = [
        "function() return ms.number(72) end",
        "function() return ms.number(154) end",
        "function() return ms.number(77) end",
    ];
    let text = draws_skin("", &draws).replace(
        "skin.value = {  }",
        &format!(
            "skin.value = {{ {} }}",
            values
                .iter()
                .enumerate()
                .map(|(k, v)| format!(
                    "{{ id = \"v{k}\", src = \"s\", x = 0, y = 32, w = 40, h = 8, divx = 10, digit = 4, value = {v} }},"
                ))
                .collect::<String>()
        ),
    );
    let text = text.replace(
        "for _, d in ipairs(",
        "for k = 0, 2 do skin.destination[#skin.destination + 1] = { id = \"v\" .. k, \
         dst = { { x = 40 * k, y = 100, w = 4, h = 8 } } } end\nfor _, d in ipairs(",
    );
    let (_d, i) = import_in(&text, FrameBudget::Unlimited);
    assert!(i.runtime.is_none(), "{:?}", i.callbacks);
    assert_eq!(
        i.callbacks
            .iter()
            .filter(|d| **d == Disposition::Lowered)
            .count(),
        7,
        "{:?}",
        i.callbacks
    );
    let mut s = common::selection::Sel::new(i.imported.skin);
    let states = record_states();
    for state in ["a folder row", "no row"] {
        let (_, v, _) = states.iter().find(|(s, _, _)| *s == state).unwrap();
        s.view(v);
        assert_eq!(drawn_of(&mut s, 4), [true, false, true, false], "{state}");
        assert_eq!(s.digits(0), "00", "{state}");
    }
}

#[cfg(feature = "dev-tools")]
mod replay_walk {
    use std::path::Path;
    use std::process::{Command, Output};

    const EXE: &str = env!("CARGO_BIN_EXE_lua_replay");

    const ENTRY: &str = "local skin = { type = 0, name = \"QZXname\", w = 1920, h = 1080,\n\
      property = { { name = \"QZXopt\", item = { { name = \"QZXoff\", op = 905 }, { name = \"QZXon\", op = 906 }, { name = \"QZXon\", op = 907 } } } } }\n\
    if not skin_config then return skin end\n\
    local ms = require(\"main_state\")\n\
    skin.source = { { id = \"QZXa\", path = \"QZXa.png\" } }\n\
    skin.value = { { id = \"QZXz\", src = \"QZXa\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 2,\n\
      value = function() return 1 / (-ms.number(111)) end } }\n\
    skin.destination = { { id = \"QZXz\", op = { 906 }, dst = { { x = 0, y = 0, w = 64, h = 64 } } } }\n\
    return skin\n";

    const FACTS: [&str; 6] = ["--autoplay", "off", "--class", "normal", "--level", "12"];

    fn png(path: &Path) {
        let f = std::fs::File::create(path).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), 64, 64);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.write_header()
            .unwrap()
            .write_image_data(&[255; 64 * 64 * 4])
            .unwrap();
    }

    fn run(root: &Path, entry: &str) -> (i32, String) {
        let Output {
            status,
            stdout,
            stderr,
        } = Command::new(EXE)
            .args(FACTS)
            .arg("--walk")
            .arg(root)
            .arg(entry)
            .output()
            .unwrap();
        let printed = String::from_utf8(stdout).unwrap() + &String::from_utf8(stderr).unwrap();
        assert!(!printed.contains("QZX"), "{printed}");
        (status.code().unwrap(), printed)
    }

    #[test]
    fn an_unselectable_row_or_an_unread_header_exits_2() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("QZXskin");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("QZXentry.luaskin"), ENTRY).unwrap();
        png(&root.join("QZXa.png"));

        let (code, out) = run(&root, "QZXentry.luaskin");
        assert_eq!(code, 2, "{out}");
        assert!(
            out.contains("skin 0 configuration 3\nunselectable\n"),
            "{out}"
        );
        let block = out
            .split("skin 0 configuration ")
            .find(|b| b.starts_with("2\n"))
            .unwrap();
        assert!(block.contains("result DISAGREE"), "{out}");
        assert!(
            out.ends_with(
                "skin 0: configurations 4, agree 2, disagree [2], unselectable [3], not compared []\n"
            ),
            "{out}"
        );

        let (code, out) = run(&root, "QZXmissing.luaskin");
        assert_eq!(code, 2, "{out}");
        assert_eq!(
            out,
            "skin 0 configuration 0\nfailed: -\n\
             skin 0: configurations 1, agree 0, disagree [], unselectable [], not compared [0]\n"
        );
    }
}
