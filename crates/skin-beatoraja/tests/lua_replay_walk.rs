//! `lua_replay --walk` as a developer runs it: the exit status, the
//! configuration indices, and no skin name in what it prints.

use std::path::Path;
use std::process::{Command, Output};

const EXE: &str = env!("CARGO_BIN_EXE_lua_replay");

/// A play skin whose option `QZXopt` has two items named `QZXon`, the
/// second unselectable, and whose number `QZXz` divides apart in Lua 5.4
/// and the reference only under the first `QZXon` (906).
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
