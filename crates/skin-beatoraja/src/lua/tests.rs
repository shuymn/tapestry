use std::cell::{Cell, RefCell};
use std::path::Path;

use super::{Cancel, LuaHeader, LuaLimit, LuaWhy, read_lua_header};
use crate::error::ImportError;
use crate::import::Config;
use skin_model::ScreenKind;

pub(crate) fn play(
    h: &LuaHeader,
    config: &Config,
    cancel: &Cancel,
) -> Result<super::LuaImported, ImportError> {
    let facts = super::facts::ImportFacts::unavailable(skin_model::ScreenKind::Play);
    match h.import(config, &facts, cancel)? {
        super::LuaOutcome::Imported(i) => Ok(i),
        super::LuaOutcome::Pending(p) => panic!("pending with no pending fact: {p:?}"),
    }
}

type Action = Box<dyn Fn()>;

thread_local! {
    static HOST_CALLS: Cell<Option<u32>> = const { Cell::new(None) };
    static AT_HOST_CALL: RefCell<Option<Action>> = RefCell::new(None);
    static AT_CONVERSION: RefCell<Option<Action>> = RefCell::new(None);
    static AT_CONVERTED: RefCell<Option<Action>> = RefCell::new(None);
    static LIVE: Cell<usize> = const { Cell::new(0) };
    pub(crate) static PASSES: Cell<usize> = const { Cell::new(0) };
    static CAPTURING: Cell<bool> = const { Cell::new(false) };
    pub(crate) static CAPTURE_CALLS: Cell<u32> = const { Cell::new(0) };
    pub(crate) static TIME_LIMIT: Cell<Option<std::time::Duration>> = const { Cell::new(None) };
}

thread_local! {
    static AT_EXPANSION: RefCell<Option<Action>> = RefCell::new(None);
    static CONTINUED_ON: Cell<bool> = const { Cell::new(false) };
    static CONTINUED: Cell<u32> = const { Cell::new(0) };
}

pub(crate) fn install_continued(lua: &mlua::Lua, env: &mlua::Table) -> mlua::Result<()> {
    if CONTINUED_ON.with(Cell::get) {
        let f = lua.create_function(|_, ()| {
            CONTINUED.with(|n| n.set(n.get() + 1));
            Ok(())
        })?;
        env.raw_set("continued", f)?;
    }
    Ok(())
}

thread_local! {
    static FAIL_AT: Cell<Option<&'static str>> = const { Cell::new(None) };
    static SITE_CHARGED: RefCell<std::collections::HashMap<&'static str, u64>> =
        RefCell::new(std::collections::HashMap::new());
    static SITE_DID: RefCell<std::collections::HashMap<&'static str, u64>> =
        RefCell::new(std::collections::HashMap::new());
}

pub(crate) fn fail_next(site: Option<&'static str>) {
    FAIL_AT.with(|f| f.set(site));
    SITE_CHARGED.with(|m| m.borrow_mut().clear());
    SITE_DID.with(|m| m.borrow_mut().clear());
}

pub(crate) fn fail_at(site: &'static str) -> bool {
    FAIL_AT.with(Cell::get) == Some(site)
}

pub(crate) fn site_charged(site: &'static str, n: u64) {
    SITE_CHARGED.with(|m| *m.borrow_mut().entry(site).or_default() += n);
}

pub(crate) fn site_did(site: &'static str) {
    SITE_DID.with(|m| *m.borrow_mut().entry(site).or_default() += 1);
}

pub(crate) fn site(site: &'static str) -> (u64, u64) {
    (
        SITE_CHARGED.with(|m| m.borrow().get(site).copied().unwrap_or(0)),
        SITE_DID.with(|m| m.borrow().get(site).copied().unwrap_or(0)),
    )
}

thread_local! {
    pub(crate) static MEMO_SLOTS: Cell<usize> = const { Cell::new(0) };
}

pub(crate) fn memo_witness(slots: usize) {
    MEMO_SLOTS.with(|n| n.set(n.get() + slots));
}

pub(crate) fn expansion_witness() {
    if let Some(f) = AT_EXPANSION.with(|a| a.borrow_mut().take()) {
        f();
    }
}

pub(crate) fn at_converted(f: impl Fn() + 'static) {
    AT_CONVERTED.with(|a| *a.borrow_mut() = Some(Box::new(f)));
}

pub(crate) fn at_expansion(f: impl Fn() + 'static) {
    AT_EXPANSION.with(|a| *a.borrow_mut() = Some(Box::new(f)));
}

pub(crate) fn capturing(on: bool) {
    CAPTURING.with(|c| c.set(on));
}

pub(crate) fn pass_witness() {
    PASSES.with(|n| n.set(n.get() + 1));
}

pub(crate) fn host_call_witness() {
    if CAPTURING.with(Cell::get) {
        CAPTURE_CALLS.with(|n| n.set(n.get() + 1));
    }
    let due = HOST_CALLS.with(|n| match n.get() {
        Some(0) => {
            n.set(None);
            true
        }
        Some(k) => {
            n.set(Some(k - 1));
            false
        }
        None => false,
    });
    if due && let Some(f) = AT_HOST_CALL.with(|a| a.borrow_mut().take()) {
        f();
    }
}

pub(crate) fn conversion_witness() {
    if let Some(f) = AT_CONVERSION.with(|a| a.borrow_mut().take()) {
        f();
    }
}

pub(crate) fn converted_witness() {
    if let Some(f) = AT_CONVERTED.with(|a| a.borrow_mut().take()) {
        f();
    }
}

pub(crate) struct Live;

impl Live {
    pub(crate) fn new() -> Self {
        LIVE.with(|n| n.set(n.get() + 1));
        Self
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        LIVE.with(|n| n.set(n.get() - 1));
    }
}

fn live() -> usize {
    LIVE.with(Cell::get)
}

fn at_host_call(n: u32, f: impl Fn() + 'static) {
    HOST_CALLS.with(|c| c.set(Some(n)));
    AT_HOST_CALL.with(|a| *a.borrow_mut() = Some(Box::new(f)));
}

fn folder(entry: &str) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("s.luaskin"), entry).unwrap();
    std::fs::write(d.path().join("p.lua"), "return 1").unwrap();
    d
}

fn header(root: &Path, cancel: &Cancel) -> Result<LuaHeader, ImportError> {
    read_lua_header(root, "s.luaskin", cancel)
}

#[track_caller]
pub(crate) fn why<T: std::fmt::Debug>(r: Result<T, ImportError>) -> LuaWhy {
    match r {
        Err(ImportError::Lua { why, .. }) => why,
        other => panic!("{other:?}"),
    }
}

const ENDLESS: &str = "local n = 0\nwhile true do n = n + 1 pcall(type, n) end";

#[test]
fn cancellation_is_seen_at_the_next_host_call_or_step() {
    for entry in [
        ENDLESS.to_owned(),
        format!("pcall(function() {ENDLESS} end)\nreturn {{}}"),
        "for i = 1, 100 do dofile(\"p.lua\") end\nwhile true do end".to_owned(),
    ] {
        let d = folder(&entry);
        let cancel = Cancel::new();
        let remote = cancel.clone();
        at_host_call(10, move || remote.cancel());
        assert_eq!(why(header(d.path(), &cancel)), LuaWhy::Cancelled, "{entry}");
        assert_eq!(live(), 0);
    }
}

#[test]
fn cancellation_is_seen_by_the_conversion() {
    let d = folder("return { type = 0 }");
    let cancel = Cancel::new();
    let remote = cancel.clone();
    AT_CONVERSION.with(|a| *a.borrow_mut() = Some(Box::new(move || remote.cancel())));
    assert_eq!(why(header(d.path(), &cancel)), LuaWhy::Cancelled);
    assert_eq!(live(), 0);
}

#[test]
fn a_panic_in_a_host_function_unwinds_and_drops_the_vm() {
    let d = folder(ENDLESS);
    at_host_call(3, || panic!("a host function panicked"));
    let r = std::panic::catch_unwind(|| header(d.path(), &Cancel::new()));
    assert!(r.is_err());
    assert_eq!(live(), 0);
    let d = folder(&format!("pcall(function() {ENDLESS} end)\nreturn {{}}"));
    at_host_call(3, || panic!("a host function panicked"));
    let r = std::panic::catch_unwind(|| header(d.path(), &Cancel::new()));
    assert!(r.is_err());
    assert_eq!(live(), 0);
}

#[cfg(feature = "dev-tools")]
#[test]
fn a_panic_in_a_host_function_closes_the_vm_in_the_hooks() {
    let base = super::vm_hooks::thread_live();
    let d = folder(ENDLESS);
    at_host_call(3, || panic!("a host function panicked"));
    let r = std::panic::catch_unwind(|| header(d.path(), &Cancel::new()));
    assert!(r.is_err());
    assert_eq!(super::vm_hooks::thread_live(), base);
}

fn no_time_cap() {
    TIME_LIMIT.with(|t| t.set(Some(std::time::Duration::MAX)));
}

#[test]
fn every_pass_drops_its_vm_on_every_outcome() {
    no_time_cap();
    let ok = folder("return { type = 0 }");
    let h = header(ok.path(), &Cancel::new()).unwrap();
    assert_eq!(live(), 0);
    super::tests::play(&h, &Config::defaults(h.header()), &Cancel::new()).unwrap();
    assert_eq!(live(), 0);
    let fails = folder("if skin_config then error(\"x\") end\nreturn { type = 0 }");
    let h = header(fails.path(), &Cancel::new()).unwrap();
    super::tests::play(&h, &Config::defaults(h.header()), &Cancel::new()).unwrap_err();
    assert_eq!(live(), 0);
    for entry in [
        "while true do end",
        "local s = \"x\"\nfor i = 1, 27 do s = s .. s end",
        "error(\"x\")",
        "return 1",
    ] {
        let d = folder(entry);
        header(d.path(), &Cancel::new()).unwrap_err();
        assert_eq!(live(), 0, "{entry}");
    }
}

#[test]
fn the_instruction_hook_covers_a_thread_the_host_creates() {
    let d = folder("return {}");
    let root = skin_model::Root::new(d.path()).unwrap();
    let pass = std::sync::Arc::new(super::test_pass(root));
    let lua = super::sandbox::vm(&pass).unwrap();
    let f = lua.load("while true do end").into_function().unwrap();
    let thread = lua.create_thread(f).unwrap();
    assert!(thread.resume::<()>(()).is_err());
    match pass.ledger.take_stop() {
        Some(super::ledger::Stop::Fault(ImportError::Lua { why, .. })) => {
            assert_eq!(why, LuaWhy::Limit(LuaLimit::Instructions));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn cancellation_is_seen_by_the_common_reader() {
    let d = folder("return { type = 0, property = { include = \"p.json\" } }");
    std::fs::write(d.path().join("p.json"), "[]").unwrap();
    let cancel = Cancel::new();
    let remote = cancel.clone();
    AT_CONVERTED.with(|a| *a.borrow_mut() = Some(Box::new(move || remote.cancel())));
    assert_eq!(why(header(d.path(), &cancel)), LuaWhy::Cancelled);
    assert_eq!(live(), 0);
}

#[test]
fn the_time_cap_spans_both_passes() {
    use std::time::{Duration, Instant};

    use super::limits::MAX_LUA_TIME;
    let d = folder(
        "if skin_config then\n\
           local s, t = \"x\", \"x\"\n\
           for i = 1, 24 do s, t = s .. s, t .. t end\n\
           while true do if s == t then end end\n\
         end\n\
         return { type = 0 }",
    );
    let mut h = header(d.path(), &Cancel::new()).unwrap();
    h.spent = MAX_LUA_TIME - Duration::from_millis(300);
    let start = Instant::now();
    let r = super::tests::play(&h, &Config::defaults(h.header()), &Cancel::new());
    let took = start.elapsed();
    assert_eq!(why(r), LuaWhy::Limit(LuaLimit::Time));
    assert!(took < Duration::from_secs(3), "{took:?}");
}

fn continued(
    body: &str,
    facts: &super::facts::ImportFacts,
) -> (Result<super::LuaOutcome, ImportError>, u32) {
    let d = folder(&format!(
        "if not skin_config then return {{ type = 0 }} end\n\
         local ms = require(\"main_state\")\n\
         {body}\n\
         return {{ type = 0 }}"
    ));
    let h = header(d.path(), &Cancel::new()).unwrap();
    CONTINUED_ON.with(|on| on.set(true));
    CONTINUED.with(|n| n.set(0));
    let r = h.import(&Config::defaults(h.header()), facts, &Cancel::new());
    CONTINUED_ON.with(|on| on.set(false));
    (r, CONTINUED.with(Cell::get))
}

// Covers: T09
#[test]
fn no_skin_code_runs_after_a_fact_stop_inside_a_protected_call() {
    use super::facts::{Fact, ImportFacts, JudgeClass};
    let unavailable = ImportFacts::unavailable(ScreenKind::Play);
    let base = ImportFacts::base(ScreenKind::Play, Fact::Known(true));
    let known = ImportFacts {
        judge_class: Fact::Known(Some(JudgeClass::Normal)),
        ..base
    };
    let (r, n) = continued("pcall(error, \"x\")\ncontinued()", &unavailable);
    assert!(matches!(r, Ok(super::LuaOutcome::Imported(_))), "{r:?}");
    assert_eq!(n, 1);
    for (api, call, facts) in [
        ("option", "33", unavailable),
        ("option", "33.0", known),
        ("option", "182", base),
        ("number", "96", unavailable),
        ("number", "96.0", known),
        ("number", "97", known),
        ("number", "96", base),
        ("text", "\"1003\"", known),
        ("text", "12", known),
    ] {
        for wrap in [
            format!("pcall(ms.{api}, {call})"),
            format!("pcall(function() return ms.{api}({call}) end)"),
            format!(
                "xpcall(function() return ms.{api}({call}) end, function(e) continued() return e end)"
            ),
        ] {
            let (r, n) = continued(&format!("{wrap}\ncontinued()"), &facts);
            match &r {
                Ok(super::LuaOutcome::Pending(_)) if facts == base => {}
                Err(_) => {}
                _ => panic!("{wrap}: {r:?}"),
            }
            assert_eq!(n, 0, "{wrap}");
        }
    }
}

fn kind_skin(ty: i32) -> tempfile::TempDir {
    folder(&format!(
        "local skin = {{ type = {ty}, w = 1920, h = 1080 }}\n\
         if not skin_config then return skin end\n\
         skin.source = {{ {{ id = \"gone\", path = \"gone.png\" }} }}\n\
         skin.value = {{ {{ id = \"ex\", src = \"gone\", w = 10, h = 1, divx = 10, digit = 4, ref = 71 }} }}\n\
         skin.destination = {{ {{ id = \"ex\", dst = {{ {{ w = 1, h = 1 }} }} }} }}\n\
         return skin\n"
    ))
}

fn kind_import(ty: i32, scene: ScreenKind) -> (Result<super::LuaOutcome, ImportError>, usize, u32) {
    let d = kind_skin(ty);
    PASSES.with(|n| n.set(0));
    crate::import::asset::ADMITS.with(|n| n.set(0));
    let cancel = Cancel::new();
    let h = header(d.path(), &cancel).unwrap();
    let facts = super::facts::ImportFacts::unavailable(scene);
    let r = h.import(&Config::defaults(h.header()), &facts, &cancel);
    (
        r,
        PASSES.with(Cell::get),
        crate::import::asset::ADMITS.with(Cell::get),
    )
}

#[test]
fn a_lua_skin_in_another_slot_refuses_before_the_configured_pass() {
    use ScreenKind::{Decision, Play, Result, Selection};
    no_time_cap();
    for (ty, scene, found) in [
        (5, Play, Selection),
        (0, Result, Play),
        (6, Play, Decision),
        (0, Decision, Play),
    ] {
        let (r, passes, admits) = kind_import(ty, scene);
        match r {
            Err(ImportError::Slot {
                at: None,
                slot,
                found: f,
            }) => assert_eq!((slot, f), (scene, found)),
            other => panic!("{ty}: {other:?}"),
        }
        assert_eq!((passes, admits), (1, 0), "{ty}");
    }
    let (r, passes, admits) = kind_import(0, Play);
    assert!(matches!(r, Err(ImportError::Asset { .. })), "{r:?}");
    assert_eq!(passes, 2);
    assert!(admits >= 1);
}

#[test]
fn a_lua_decision_skin_imports_into_its_own_slot() {
    no_time_cap();
    let (r, passes, admits) = kind_import(6, ScreenKind::Decision);
    let Ok(super::LuaOutcome::Imported(i)) = r else {
        panic!("{r:?}");
    };
    assert_eq!(i.imported.skin.kind(), ScreenKind::Decision);
    assert!(
        i.imported.report.notes.iter().any(|n| n.kind
            == crate::import::NoteKind::Unsupported {
                object: crate::import::Object::Value,
            }),
        "{:?}",
        i.imported.report.notes
    );
    assert_eq!((passes, admits), (2, 0));
}
