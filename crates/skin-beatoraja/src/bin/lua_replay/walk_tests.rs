use crate::script::Script;
use crate::tests::{dst, folder, options};
use crate::walk::{self, Configured, text};
use crate::{Options, parse, replay};

/// A number whose value Lua 5.4 and LuaJ divide apart (a finding), shown
/// only under option `fc`'s non-default item `on` (906).
fn on_only() -> String {
    format!(
        "skin.value = {{ {{ id = \"z\", src = \"a\", x = 0, y = 0, w = 60, h = 6, divx = 10, digit = 2,\n\
           value = function() return 1 / (-ms.number(111)) end }} }}\n{}",
        dst("\"z\"", 0, "op = { 906 },")
    )
}

fn walk(dir: &std::path::Path, entry: &str, o: &Options) -> Vec<Configured> {
    walk::walk(dir, entry, o, &mut |_, _| {})
}

fn findings(c: &Configured) -> usize {
    match c {
        Configured::Replayed(r) => r.findings.len(),
        other => panic!("not replayed: {other:?}"),
    }
}

/// The words of `out`, split at every character that is not a letter,
/// digit or underscore.
fn words(out: &str) -> Vec<&str> {
    out.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect()
}

/// Asserts `out` names none of `folder`'s file and option strings.
fn names_nothing(out: &str) {
    for name in ["s.luaskin", "a.png"] {
        assert!(!out.contains(name), "{name} in {out}");
    }
    let words = words(out);
    for name in ["luaskin", "png", "fc", "on", "off"] {
        assert!(!words.contains(&name), "{name} in {out}");
    }
}

#[test]
fn a_disagreement_only_a_row_reaches_names_its_configuration() {
    let d = folder(&on_only());
    let mut o = options(Script::full());
    let walked = walk(d.path(), "s.luaskin", &o);
    assert_eq!(walked.len(), 3);
    assert_eq!(findings(&walked[0]), 0);
    assert_eq!(findings(&walked[1]), 0);
    assert!(findings(&walked[2]) > 0);
    let Configured::Replayed(on) = &walked[2] else {
        unreachable!()
    };
    assert!(
        on.findings
            .iter()
            .any(|f| f.what.contains("luaj-operator: / unary -")),
        "{}",
        on.text(0, true, true)
    );

    o.local = false;
    let (out, status) = text(4, &walked, &o);
    assert_eq!(status, 1, "{out}");
    assert!(
        out.lines().any(|l| l
            == "skin 4: configurations 3, agree 2, disagree [2], unselectable [], not compared []"),
        "{out}"
    );
    let block = out
        .split("skin 4 configuration ")
        .find(|b| b.starts_with("2\n"))
        .unwrap();
    assert!(block.contains("result DISAGREE"), "{out}");
    names_nothing(&out);
}

#[test]
fn the_default_configuration_replays_as_before() {
    let d = folder(&on_only());
    let o = options(Script::full());
    let before = replay(d.path(), "s.luaskin", &o).unwrap();
    let walked = walk(d.path(), "s.luaskin", &o);
    let Configured::Replayed(first) = &walked[0] else {
        panic!("not replayed: {:?}", walked[0])
    };
    assert!(before.passes());
    assert_eq!(first.text(0, true, true), before.text(0, true, true));
}

#[test]
fn a_panicking_configuration_is_not_compared_and_the_walk_goes_on() {
    let d = folder(&on_only());
    let mut o = options(Script::full());
    o.panic_at = Some(1);
    o.local = false;
    let mut seen = Vec::new();
    let walked = walk::walk(d.path(), "s.luaskin", &o, &mut |k, _| seen.push(k));
    assert_eq!(seen, [0, 1, 2]);
    let (out, status) = text(0, &walked, &o);
    assert_eq!(status, 2, "{out}");
    assert!(out.contains("skin 0 configuration 1\nfailed: -\n"), "{out}");
    assert!(
        out.lines().any(|l| l
            == "skin 0: configurations 3, agree 1, disagree [2], unselectable [], not compared [1]"),
        "{out}"
    );
    o.local = true;
    assert!(text(0, &walked, &o).0.contains("failed: panic\n"));
}

#[test]
fn an_unread_header_is_configuration_0_not_compared() {
    let d = folder("");
    let mut o = options(Script::full());
    o.local = false;
    let walked = walk(d.path(), "missing.luaskin", &o);
    let (out, status) = text(0, &walked, &o);
    assert_eq!(status, 2, "{out}");
    assert_eq!(
        out,
        "skin 0 configuration 0\nfailed: -\n\
         skin 0: configurations 1, agree 0, disagree [], unselectable [], not compared [0]\n"
    );
}

#[test]
fn an_unselectable_row_is_incomplete_whatever_else_disagrees() {
    let (line, status) = walk::summary(0, &[Configured::Unselectable]);
    assert_eq!(status, 2, "{line}");
    let disagrees = walk(
        folder(&on_only()).path(),
        "s.luaskin",
        &options(Script::full()),
    )
    .into_iter()
    .chain([Configured::Unselectable])
    .collect::<Vec<_>>();
    let (line, status) = walk::summary(0, &disagrees);
    assert_eq!(status, 2, "{line}");
    assert_eq!(
        line,
        "skin 0: configurations 4, agree 2, disagree [2], unselectable [3], not compared []\n"
    );
}

#[test]
fn walk_takes_no_named_configuration() {
    let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert!(parse(&args(&["--walk", "/work/s", "s.luaskin"])).is_some_and(|(o, _)| o.walk));
    assert!(
        parse(&args(&[
            "--walk",
            "--option",
            "fc",
            "on",
            "/work/s",
            "s.luaskin"
        ]))
        .is_none()
    );
    assert!(
        parse(&args(&[
            "--file",
            "f",
            "a",
            "--walk",
            "/work/s",
            "s.luaskin"
        ]))
        .is_none()
    );
}
