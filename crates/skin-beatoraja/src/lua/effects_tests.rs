use super::callback_tests::{gauge, image, outcome, reader_entry, skin, writer_chunk};
use super::{Disposition, LuaLimit, LuaWhy, Unsupported};
use crate::error::ImportError;
use crate::import::callback::LOWERED;

const READER: &str = "function() return skin_config.option[\"x\"] == 1 end";

fn beside(pre: &str, draw: &str) -> String {
    skin(
        &format!("skin_config.option.x = 1\n{pre}\nlocal d = {draw}"),
        &format!("{}{}", image("d"), gauge(READER)),
    )
}

fn d_line(pre: &str) -> u32 {
    4 + u32::try_from(pre.lines().count().max(1)).unwrap() + 1
}

#[track_caller]
fn opens(pre: &str, draw: &str, writes: bool) {
    let (r, callbacks) = outcome(&beside(pre, draw), &[]);
    match r {
        Err(ImportError::Lua {
            why:
                LuaWhy::Critical {
                    field: "draw",
                    why: Unsupported::Interference,
                },
            at: Some(at),
        }) => assert_eq!(
            (at.file.as_str(), at.line),
            ("s.luaskin", d_line(pre)),
            "{pre} / {draw}"
        ),
        other => panic!("{pre} / {draw}: {other:?}"),
    }
    let first = callbacks.first().copied();
    if writes {
        assert_eq!(
            first,
            Some(Disposition::Replaced(Unsupported::Writes)),
            "{pre} / {draw}"
        );
    } else {
        assert!(
            matches!(first, Some(Disposition::Replaced(w)) if w != Unsupported::Writes)
                || first == Some(Disposition::Lowered),
            "{pre} / {draw}: {first:?}"
        );
    }
}

#[track_caller]
fn closed(pre: &str, draw: &str) {
    let (r, callbacks) = outcome(&beside(pre, draw), &[]);
    r.unwrap_or_else(|e| panic!("{pre} / {draw}: {e:?}"));
    assert_eq!(
        callbacks.get(1),
        Some(&Disposition::Lowered),
        "{pre} / {draw}: {callbacks:?}"
    );
}

#[test]
fn a_frame_time_writer_of_the_option_path_voids_every_fold() {
    LOWERED.with(|l| l.borrow_mut().clear());
    let a = writer_chunk("cfg.option = { x = 2 }");
    let (r, callbacks) = outcome(&reader_entry(), &[("a.lua", &a)]);
    match r {
        Err(ImportError::Lua {
            why:
                LuaWhy::Critical {
                    field: "draw",
                    why: Unsupported::Interference,
                },
            at: Some(at),
        }) => assert_eq!((at.file.as_str(), at.line), ("a.lua", 3)),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        callbacks,
        [
            Disposition::Replaced(Unsupported::Writes),
            Disposition::Refused
        ]
    );
    assert!(LOWERED.with(|l| l.borrow().is_empty()));
    LOWERED.with(|l| l.borrow_mut().clear());
    let a = writer_chunk("");
    let (r, callbacks) = outcome(&reader_entry(), &[("a.lua", &a)]);
    r.unwrap();
    assert_eq!(callbacks, [Disposition::Lowered, Disposition::Lowered]);
    let lowered = LOWERED.with(|l| l.borrow().clone());
    assert!(lowered.iter().any(|s| s == "true"), "{lowered:?}");
}

#[test]
fn an_assignment_to_env_is_a_write() {
    opens(
        "",
        "function() _ENV = { skin_config = skin_config } return true end",
        true,
    );
    closed("", "function() local _ENV = { } return true end");
}

#[test]
fn a_capture_with_a_metatable_opens_the_candidate() {
    opens(
        "local e = setmetatable({}, {})",
        "function() local _ENV = e return true end",
        false,
    );
    opens(
        "local t = setmetatable({}, {})",
        "function() return t.x == 1 end",
        false,
    );
    closed("local t = {}", "function() return t.x == 1 end");
}

#[test]
fn every_frame_time_write_opens_the_candidate() {
    for (pre, draw) in [
        ("", "function() g = 1 return true end"),
        ("", "function() skin_config.option.x = 2 return true end"),
        (
            "local t = {}",
            "function() table.insert(t, 1) return true end",
        ),
        ("", "function() setmetatable({}, {}) return true end"),
        ("", "function() ms.set_timer(1, 0) return true end"),
    ] {
        opens(pre, draw, true);
    }
    closed("", "function() local g = 1 g = 2 return true end");
    closed("local t = {}", "function() return #t > 0 end");
}

#[test]
fn a_call_outside_the_subset_opens_the_candidate() {
    let helper = "local function h() return true end";
    let replace = "local function r() return \"b\" end";
    for (pre, draw) in [
        ("", "function() return f() end"),
        ("", "function() return require(\"x\") end"),
        ("", "function() return dofile(\"x.lua\") end"),
        ("", "function() return string.gsub(\"a\", \"a\", {}) end"),
        (
            replace,
            "function() return string.gsub(\"a\", \"a\", r) end",
        ),
        ("", "function() return pcall(f) end"),
        (helper, "function() return xpcall(h, f) end"),
        (helper, "function() return xpcall(f, h) end"),
        ("", "function() local f = function() end return true end"),
        ("", "function() return getmetatable(\"\") end"),
        ("", "function() return (\"x\"):sub(1) end"),
    ] {
        opens(pre, draw, false);
    }
    for (pre, draw) in [
        (helper, "function() return h() end"),
        (helper, "function() return pcall(h) end"),
        (helper, "function() return xpcall(h, h) end"),
        ("", "function() return string.gsub(\"a\", \"a\", \"b\") end"),
        ("", "function() return string.format(\"%s\", \"x\") end"),
    ] {
        closed(pre, draw);
    }
}

#[test]
fn tostring_is_outside_the_subset() {
    let pre = "pcall(function() local m = getmetatable(\"\") if type(m) == \"table\" then \
               m.__tostring = function() skin_config.option.x = 2 return \"\" end end end)";
    opens(pre, "function() return tostring(\"x\") == \"x\" end", false);
    closed(pre, "function() return type(\"x\") == \"string\" end");
}

#[test]
fn an_operator_outside_the_subset_opens_the_candidate() {
    for (pre, draw) in [
        ("", "function(p) return p + 1 > 0 end"),
        ("", "function() return \"a\" + 1 > 0 end"),
        ("local t = {}", "function() return t .. \"x\" end"),
        ("", "function(u) return #u > 0 end"),
        ("", "function(u, v) return u == v end"),
        (
            "local s = \"a\"",
            "function() local b = string.byte(s) return math.floor(b) > 0 end",
        ),
        ("", "function() return 1 & 1 == 1 end"),
    ] {
        opens(pre, draw, false);
    }
    for (pre, draw) in [
        ("", "function() local a = 1 a = 2 return a end"),
        ("", "function(u) return u == 1 end"),
        (
            "",
            "function() local tx1 = ms.text(1) local tx2 = ms.text(2) return tx1 .. \" > \" .. tx2 end",
        ),
        ("", "function() return ms.event_index(55) == 2 end"),
        ("", "function() return math.floor(ms.number(1) / 2) > 0 end"),
    ] {
        closed(pre, draw);
    }
}

#[test]
fn an_iterator_outside_the_subset_opens_the_candidate() {
    for draw in [
        "function(p) for _ in tostring, p do end return true end",
        "function(u) for _ in pairs(u) do end return true end",
    ] {
        opens("", draw, false);
    }
    closed(
        "",
        "function() for _, v in ipairs({ 1 }) do end return true end",
    );
}

#[test]
fn a_statement_outside_the_subset_opens_the_candidate() {
    for draw in [
        "function() local x <const> = 1 return true end",
        "function() local function f() end return true end",
    ] {
        opens("", draw, false);
    }
    closed(
        "",
        "function() local x = 1 do local y = x end return true end",
    );
}

#[test]
fn a_root_that_is_no_skin_closure_opens_the_candidate() {
    let entry = skin(
        "skin_config.option.x = 1",
        &format!("{}{}", image("type"), gauge(READER)),
    );
    match outcome(&entry, &[]).0 {
        Err(ImportError::Lua {
            why:
                LuaWhy::Critical {
                    why: Unsupported::Interference,
                    ..
                },
            at: Some(at),
        }) => assert_eq!((at.file.as_str(), at.line), ("s.luaskin", 0)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn writers_never_lower() {
    let latch = "local max_timer = 0\n\
                 local function latch() max_timer = ms.timer(1) return true end";
    let (r, callbacks) = outcome(&skin(latch, &image("function() return latch() end")), &[]);
    r.unwrap();
    assert_eq!(callbacks, [Disposition::Replaced(Unsupported::Writes)]);
    let (r, callbacks) = outcome(
        &number(
            "local _number = 0",
            "function() _number = ms.number(101) return _number end",
        ),
        &[],
    );
    match r {
        Err(ImportError::Lua {
            why:
                LuaWhy::Critical {
                    field: "value",
                    why: Unsupported::Writes,
                },
            ..
        }) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(callbacks, [Disposition::Refused]);
}

fn number(pre: &str, value: &str) -> String {
    skin(
        &format!(
            "{pre}\nskin.value = {{ {{ id = \"v\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 4,\n\
               value = {value} }} }}"
        ),
        "{ id = \"v\", dst = { { x = 0, y = 0, w = 6, h = 6 } } },",
    )
}

#[test]
fn a_value_s_role_covers_its_whole_tree() {
    let refused = |entry: &str| match outcome(entry, &[]).0 {
        Err(ImportError::Lua {
            why:
                LuaWhy::Critical {
                    field: "value",
                    why,
                },
            ..
        }) => why,
        other => panic!("{entry}: {other:?}"),
    };
    let helper = "local function dummy(id) if id == 0 then return 0 end return ms.number(id) end\n\
                  local function shown(id) return dummy(id) end";
    assert_eq!(
        refused(&number(
            helper,
            "function() return dummy(110) + shown(101) + #\"\" end"
        )),
        Unsupported::Construct("#")
    );
    assert_eq!(
        refused(&number(
            "",
            "function() local id = 101 if id > 0 then return ms.number(id) + #\"\" end return 0 end"
        )),
        Unsupported::Construct("#")
    );
    assert_eq!(
        refused(&number("", "function(p) return ms.number(p) end")),
        Unsupported::Unresolved("id")
    );
    assert_eq!(
        refused(&number("local t = { }", "function() return t.f(1) end")),
        Unsupported::Interference
    );
    for (pre, value) in [
        (helper, "function() return shown(110) + #\"\" end"),
        (
            "",
            "function() local id = 110 if id > 0 then return ms.number(id) + #\"\" end return 0 end",
        ),
    ] {
        let (r, callbacks) = outcome(&number(pre, value), &[]);
        r.unwrap_or_else(|e| panic!("{value}: {e:?}"));
        assert!(
            matches!(callbacks.as_slice(), [Disposition::Replaced(_)]),
            "{value}: {callbacks:?}"
        );
    }
}

fn two_lowerings() -> String {
    skin(
        "",
        &format!(
            "{}{}",
            image("function() return true end"),
            image("function() return false end")
        ),
    )
}

fn one_lowering() -> String {
    skin("", &image("function() return true end"))
}

#[track_caller]
fn too_long(entry: &str) -> Option<u32> {
    match outcome(entry, &[]).0 {
        Err(ImportError::Lua {
            why: LuaWhy::Limit(super::LuaLimit::AnalysisTime),
            at,
        }) => at.map(|a| a.line),
        other => panic!("{other:?}"),
    }
}

const PAST: std::time::Duration = std::time::Duration::from_secs(6);
const HALF: std::time::Duration = std::time::Duration::from_secs(3);

#[test]
fn time_past_the_budget_inside_the_walk_refuses_at_its_root() {
    use super::clock::fake;
    fake::at_root(|| fake::advance(PAST));
    assert_eq!(too_long(&one_lowering()), Some(10));
    fake::at_phase(super::clock::Phase::Walk, true, || fake::advance(PAST));
    assert_eq!(too_long(&one_lowering()), None);
}

#[test]
fn time_between_phases_does_not_count() {
    use super::clock::{Phase, fake};
    super::tests::at_expansion(|| fake::at_phase(Phase::Lower, false, || fake::advance(PAST)));
    let (r, callbacks) = outcome(&two_lowerings(), &[]);
    r.unwrap();
    assert_eq!(callbacks, [Disposition::Lowered, Disposition::Lowered]);
    fake::at_phase(Phase::Walk, true, || fake::advance(HALF));
    outcome(&two_lowerings(), &[]).0.unwrap();
}

#[test]
fn the_last_phase_s_time_is_checked_when_it_ends() {
    use super::clock::{Phase, fake};
    super::tests::at_expansion(|| fake::advance(PAST));
    assert_eq!(too_long(&one_lowering()), Some(10));
    fake::at_phase(Phase::Walk, true, || fake::advance(HALF));
    super::tests::at_expansion(|| fake::advance(HALF));
    assert_eq!(too_long(&one_lowering()), Some(10));
}

#[test]
fn a_parameter_assigned_again_takes_no_call_site_id() {
    let pre = "local function shown(id)\n  id = 101\n  return ms.number(id)\nend";
    match outcome(
        &number(pre, "function() return shown(110) + #\"\" end"),
        &[],
    )
    .0
    {
        Err(ImportError::Lua {
            why: LuaWhy::Critical { field: "value", .. },
            ..
        }) => {}
        other => panic!("{other:?}"),
    }
}

fn work(entry: &str) -> u64 {
    super::callback_tests::run_with(entry, &[], &super::Cancel::new())
        .unwrap()
        .usage
        .analysis_work
}

#[test]
fn a_protected_format_s_bytes_are_charged() {
    let call = |n: usize| {
        let fmt = "x".repeat(n);
        skin(
            "",
            &image(&format!(
                "function() return pcall(string.format, \"{fmt}%d\", 1) end"
            )),
        )
    };
    let (short, long) = (work(&call(0)), work(&call(60_000)));
    assert!(long - short >= 60_000, "{short} {long}");
}

#[test]
fn every_name_a_statement_lists_is_charged() {
    let names = |n: usize| {
        let list = (0..n)
            .map(|k| format!("a{k}"))
            .collect::<Vec<_>>()
            .join(", ");
        skin(
            "",
            &image(&format!(
                "function() local {list} {list} = 1 return true end"
            )),
        )
    };
    let (one, many) = (work(&names(1)), work(&names(100)));
    assert!(many - one >= 5 * 99, "{one} {many}");
}

#[test]
fn an_image_set_s_role_scan_is_timed() {
    use super::clock::{Phase, fake};
    fake::at_phase(Phase::Scan, true, || fake::advance(PAST));
    let entry = skin(
        "skin.imageset = { { id = \"s\", ref = 10, images = { \"i\", \"i\" }, value = function() return 1 end } }",
        "{ id = \"s\", dst = { { w = 64, h = 64 } } },",
    );
    assert_eq!(too_long(&entry), Some(4));
}

#[test]
fn a_protected_writer_writes() {
    opens(
        "",
        "function() pcall(ms.set_timer, 1, 0) return true end",
        true,
    );
    opens(
        "",
        "function() pcall(setmetatable, {}, {}) return true end",
        true,
    );
}

#[test]
fn a_counting_timer_is_no_slot() {
    let entry = skin(
        "local n = 0",
        "{ id = \"i\", timer = function() n = n + 1 return 0 end, dst = { { w = 64, h = 10 } } },",
    );
    let (r, callbacks) = outcome(&entry, &[]);
    r.unwrap();
    assert_eq!(
        callbacks,
        [Disposition::Replaced(Unsupported::Construct(
            "a slot in a candidate that is not closed"
        ))]
    );
}

#[test]
fn a_number_for_a_string_parameter_stays_in_the_subset() {
    for draw in [
        "function() return string.match(-102, \"notesgraph\") == nil end",
        "function() return string.len(1.5) == 3 end",
        "function() return string.sub(12345, 2, 3) == \"23\" end",
        "function() return string.find(1234, 23) == 2 end",
        "function() return string.gsub(\"abc\", \"b\", 50) == \"a50c\" end",
    ] {
        closed("", draw);
    }
    opens("", "function() return string.match({}, \"x\") end", false);
    opens(
        "",
        "function() return string.sub(\"abc\", \"2\") end",
        false,
    );
}

#[track_caller]
fn opens_at(pre: &str, draw: &str, line: u32) {
    match outcome(&beside(pre, draw), &[]).0 {
        Err(ImportError::Lua {
            why:
                LuaWhy::Critical {
                    field: "draw",
                    why: Unsupported::Interference,
                },
            at: Some(at),
        }) => assert_eq!(
            (at.file.as_str(), at.line),
            ("s.luaskin", line),
            "{pre} / {draw}"
        ),
        other => panic!("{pre} / {draw}: {other:?}"),
    }
}

#[test]
fn a_local_assigned_numbers_only_is_a_number() {
    closed(
        "",
        "function()\n\
           local p = 368 / 74 * 100\n\
           p = math.ceil(p * 100) / 100\n\
           return (p .. \"%\") ~= \"\"\n\
         end",
    );
    closed(
        "",
        "function()\n\
           local s = 0\n\
           for i = 1, 3 do s = s + i end\n\
           return s > 2\n\
         end",
    );
}

#[test]
fn a_local_s_kind_joins_every_value_it_is_given() {
    let d = d_line("");
    opens_at(
        "",
        "function(u)\n\
           local a = 1\n\
           local x = a + 1\n\
           if u then a = {} end\n\
           return a * 2 > x\n\
         end",
        d + 2,
    );
    opens_at(
        "",
        "function(u)\n\
           local f = string.len\n\
           if u then f = {} end\n\
           return f(\"ab\") > 0\n\
         end",
        d + 3,
    );
}

#[test]
fn joined_closures_lose_their_refinement() {
    let pre = "local function h1() return 1 end\nlocal function h2() return 2 end";
    let d = d_line(pre);
    opens_at(
        pre,
        "function(u)\n\
           local f = h1\n\
           if u then f = h2 end\n\
           return f() > 0\n\
         end",
        d + 3,
    );
    closed(
        pre,
        "function(u)\n\
           local f = h1\n\
           if u then f = h1 end\n\
           return f() > 0\n\
         end",
    );
}

#[test]
fn a_kind_found_in_a_later_pass_reaches_earlier_reads() {
    opens_at(
        "",
        "function()\n\
           local a, b = 1, 1\n\
           for i = 1, 2 do local x = a + 1 a = b b = {} end\n\
           return true\n\
         end",
        d_line("") + 2,
    );
}

#[test]
fn a_local_another_function_assigns_is_unknown() {
    opens_at(
        "",
        "function(u)\n\
           local a = 1\n\
           local x = a == u\n\
           local g = function() a = {} end\n\
           return x\n\
         end",
        d_line("") + 2,
    );
}

fn chain(n: usize) -> String {
    let names = (0..n).map(|k| format!("a{k}")).collect::<Vec<_>>();
    let steps = (0..n - 1)
        .map(|k| format!("a{k} = a{}", k + 1))
        .collect::<Vec<_>>()
        .join(" ");
    skin(
        "",
        &image(&format!(
            "function()\n\
               local {} = {}\n\
               for i = 1, 2 do {steps} a{} = {{}} end\n\
               return true\n\
             end",
            names.join(", "),
            vec!["1"; n].join(", "),
            n - 1
        )),
    )
}

fn passes(entry: &str) -> (usize, bool) {
    super::effects::PASSES.with(|c| c.set((0, false)));
    work(entry);
    super::effects::PASSES.with(std::cell::Cell::get)
}

#[test]
fn the_kind_passes_converge_within_their_bound_and_are_charged() {
    assert_eq!(passes(&chain(2)), (3, false));
    assert_eq!(passes(&chain(190)), (191, false));
    let (short, long) = (work(&chain(2)), work(&chain(190)));
    assert!(long - short >= 190 * 190, "{short} {long}");
}

const HELPER: &str = "local function h()\nreturn {} + 1\nend";

#[test]
fn a_helper_the_kind_passes_reach_is_reported_by_its_own_walk() {
    let d = d_line(HELPER);
    opens_at(
        HELPER,
        "function()\n\
           local a = 1\n\
           local bad = {} + 1\n\
           a = 2\n\
           return h()\n\
         end",
        d + 2,
    );
    opens_at(
        HELPER,
        "function()\n\
           local a = 1\n\
           a = 2\n\
           return h()\n\
         end",
        d - 2,
    );
    opens_at(HELPER, "function()\n  return h()\nend", d - 2);
    let pre = "local function h2() return {} + 1 end\n\
               local function h1()\n\
               local a = 1\n\
               local bad = {} + 1\n\
               a = 2\n\
               return h2()\n\
               end";
    opens_at(pre, "function() return h1() end", d_line(pre) - 4);
    let latch = "local max_timer = 0\n\
                 local function latch() max_timer = ms.timer(1) return true end";
    let (r, callbacks) = outcome(
        &skin(
            latch,
            &image("function() local a = 1 a = 2 return latch() end"),
        ),
        &[],
    );
    r.unwrap();
    assert_eq!(callbacks, [Disposition::Replaced(Unsupported::Writes)]);
}

#[test]
fn a_helper_s_results_are_charged_before_they_are_copied() {
    let pre = "local function h() return 1, 2, 3 end";
    super::tests::fail_next(Some("walk results"));
    let r = outcome(&beside(pre, "function() return h() == 1 end"), &[]).0;
    let copied = super::tests::site("walk results").1;
    super::tests::fail_next(None);
    match r {
        Err(ImportError::Lua {
            why: LuaWhy::Limit(LuaLimit::AnalysisWork),
            ..
        }) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(copied, 0);
    closed(pre, "function() return h() == 1 end");
    assert!(super::tests::site("walk results").1 > 0);
}

#[test]
fn assignments_of_every_shape_join_their_kinds() {
    let d = d_line("");
    opens_at(
        "",
        "function(u)\n\
           local a, b = 1, {}\n\
           if u then a, b = b, a end\n\
           return a + 1 > 0\n\
         end",
        d + 3,
    );
    closed(
        "",
        "function(u)\n\
           local a, b = 1, 2\n\
           if u then a, b = b, a end\n\
           return a + b > 0\n\
         end",
    );
    let two = "local function two() return 1, {} end";
    opens_at(
        two,
        "function()\n\
           local a, b = 0, 0\n\
           a, b = two()\n\
           return b + 1 > 0\n\
         end",
        d_line(two) + 3,
    );
    closed(
        two,
        "function()\n\
           local a, b = 0, 0\n\
           a, b = two()\n\
           return a + 1 > 0\n\
         end",
    );
    opens_at(
        "",
        "function()\n\
           local x = 1\n\
           repeat local x = 2 x = {} until x + 1 > 0\n\
           return true\n\
         end",
        d + 2,
    );
    closed(
        "",
        "function()\n\
           local x = {}\n\
           repeat local x = 2 x = 3 until x + 1 > 0\n\
           return true\n\
         end",
    );
    closed(
        "",
        "function()\n\
           local a = 1\n\
           do local a = {} a = {} end\n\
           a = 2\n\
           return a + 1 > 0\n\
         end",
    );
    opens_at(
        "",
        "function()\n\
           local a = {}\n\
           do local a = 1 a = 2 end\n\
           a = {}\n\
           return a + 1 > 0\n\
         end",
        d + 4,
    );
    opens_at(
        "",
        "function()\n\
           for k in ipairs({ 1 }) do k = {} local y = k + 1 end\n\
           return true\n\
         end",
        d + 1,
    );
    closed(
        "",
        "function()\n\
           for k in ipairs({ 1 }) do k = k + 1 local y = k * 2 end\n\
           return true\n\
         end",
    );
}
