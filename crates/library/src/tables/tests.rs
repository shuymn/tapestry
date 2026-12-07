use std::fs;
use std::path::{Path, PathBuf};

use super::*;

const A: &str = "0123456789abcdef0123456789abcdef";
const B: &str = "fedcba9876543210FEDCBA9876543210";
const C: &str = "00000000000000000000000000000001";
const LEVELS: usize = 5_000;

fn md5(text: &str) -> [u8; 16] {
    md5_of(text).unwrap()
}

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn store(&self) -> TableStore {
        self.store_of(LEVELS)
    }

    fn store_of(&self, max_levels: usize) -> TableStore {
        TableStore::new(self.dir.path().join("data").join("tables"), max_levels)
    }

    fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join("in").join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn stored(&self) -> Vec<PathBuf> {
        let dir = self.dir.path().join("data").join("tables");
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let paths = entries.map(|e| e.unwrap().path());
        paths
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect()
    }
}

fn header_text(name: &str, data_url: &str) -> String {
    format!(r#"{{"name": "{name}", "symbol": "★", "data_url": "{data_url}", "course": [[]]}}"#)
}

fn data_text(entries: &[(&str, &str)]) -> String {
    let items: Vec<String> = entries
        .iter()
        .map(|(level, md5)| format!(r#"{{"level": "{level}", "md5": "{md5}", "title": "t"}}"#))
        .collect();
    format!("[{}]", items.join(","))
}

fn link(target: &Path, link: &Path) -> Option<()> {
    #[cfg(windows)]
    let made = if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    };
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link);
    match made {
        Ok(()) => Some(()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => None,
        // ERROR_PRIVILEGE_NOT_HELD: links need Developer Mode or elevation.
        Err(e) if cfg!(windows) && e.raw_os_error() == Some(1314) => None,
        Err(e) => panic!("cannot create a link: {e}"),
    }
}

#[test]
fn an_import_is_stored_listed_and_removed() {
    let fx = Fixture::new();
    let header = fx.write("t/header.json", &header_text("Table", "unused.json"));
    let data = fx.write("other/data.json", &data_text(&[("1", A), ("2", B)]));
    let store = fx.store();
    let imported = store.import(&header, Some(&data)).unwrap();
    assert!(!imported.replaced);
    assert_eq!(imported.skipped, 0);
    assert_eq!(fx.stored().len(), 1);
    let loaded = store.load();
    assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
    assert_eq!(loaded.tables, std::slice::from_ref(&imported.table));
    let table = &loaded.tables[0];
    assert_eq!(table.name, "Table");
    assert_eq!(table.label(&table.levels[1]), "★2");
    assert_eq!(table.levels[1].md5s, [md5(B)]);

    let again = store.import(&header, Some(&data)).unwrap();
    assert!(again.replaced);
    assert_eq!(fx.stored().len(), 1);

    store.remove("Table").unwrap();
    assert!(fx.stored().is_empty());
    assert!(store.load().tables.is_empty());
    assert!(matches!(store.remove("Table"), Err(TableError::NotFound(n)) if n == "Table"));
}

#[test]
fn a_library_rebuild_keeps_the_tables() {
    let fx = Fixture::new();
    let root = fx.dir.path().join("data");
    fs::create_dir_all(&root).unwrap();
    let db = root.join("library.db");
    drop(crate::Library::open(&db).unwrap());
    let header = fx.write("header.json", &header_text("Kept", "data.json"));
    fx.write("data.json", &data_text(&[("1", A)]));
    fx.store().import(&header, None).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    drop(conn);
    let (_lib, opened) = crate::Library::open(&db).unwrap();
    assert_eq!(opened, crate::Opened::Rebuilt { old_version: 1 });
    let names: Vec<String> = fx
        .store()
        .load()
        .tables
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(names, ["Kept"]);
}

#[test]
fn levels_follow_level_order_then_first_appearance() {
    let header = Header::parse(
        br#"{"name": "T", "level_order": [3, "1", "9", true, "3"], "data_url": "d.json"}"#,
    )
    .unwrap();
    let parsed = header
        .with_data(
            format!(
                r#"[{{"level": "2", "md5": "{A}"}}, {{"level": 1, "md5": "{B}"}},
                   {{"level": "3", "md5": "{C}"}}, {{"level": "0", "md5": "{A}"}},
                   {{"level": "1", "md5": "{B}"}},
                   {{"level": "1", "sha256": "{A}{A}"}}, {{"level": "1", "md5": ""}},
                   {{"md5": "{A}"}}, {{"level": null, "md5": "{A}"}}, 7]"#
            )
            .as_bytes(),
        )
        .unwrap();
    let levels: Vec<(&str, usize)> = parsed
        .table
        .levels
        .iter()
        .map(|l| (l.level.as_str(), l.md5s.len()))
        .collect();
    assert_eq!(levels, [("3", 1), ("1", 1), ("2", 1), ("0", 1)]);
    assert_eq!(parsed.skipped, 5);
}

#[test]
fn a_header_without_a_name_or_malformed_json_is_refused() {
    for text in [
        &br#"{"symbol": "x"}"#[..],
        br#"{"name": ""}"#,
        br#"{"name": 3}"#,
    ] {
        assert!(matches!(Header::parse(text), Err(TableError::NoName)));
    }
    for text in [&b"{"[..], b"[]", br#"{"name": "a"} x"#] {
        assert!(matches!(
            Header::parse(text),
            Err(TableError::Json {
                input: Input::Header,
                ..
            })
        ));
    }
    let header = Header::parse(b"\xEF\xBB\xBF{\"name\": \"bom\"}").unwrap();
    assert!(matches!(
        header.with_data(br#"{"level": "1"}"#),
        Err(TableError::Json {
            input: Input::Data,
            ..
        })
    ));
}

#[test]
fn a_relative_data_url_resolves_in_the_headers_folder() {
    let fx = Fixture::new();
    let header = fx.write("t/header.json", &header_text("T", "./sub/data.json"));
    fx.write("t/sub/data.json", &data_text(&[("1", A)]));
    let imported = fx.store().import(&header, None).unwrap();
    assert_eq!(imported.table.levels[0].md5s, [md5(A)]);
}

#[test]
fn a_data_url_that_leaves_the_folder_is_refused() {
    let fx = Fixture::new();
    fx.write("data.json", &data_text(&[("1", A)]));
    type Check = fn(&TableError) -> bool;
    let cases: [(&str, Check); 6] = [
        ("../data.json", |e| {
            matches!(e, TableError::DataUrlEscape(_))
        }),
        ("sub/../../data.json", |e| {
            matches!(e, TableError::DataUrlEscape(_))
        }),
        ("http://example.invalid/data.json", |e| {
            matches!(e, TableError::DataUrlAbsolute(_))
        }),
        ("https://example.invalid/data.json", |e| {
            matches!(e, TableError::DataUrlAbsolute(_))
        }),
        ("/data.json", |e| {
            matches!(e, TableError::DataUrlAbsolute(_))
        }),
        ("C:\\data.json", |e| {
            matches!(e, TableError::DataUrlAbsolute(_))
        }),
    ];
    for (url, expected) in cases {
        let header = fx.write(
            "t/header.json",
            &header_text("T", &url.replace('\\', "\\\\")),
        );
        fs::create_dir_all(header.parent().unwrap().join("sub")).unwrap();
        let e = fx.store().import(&header, None).unwrap_err();
        assert!(expected(&e), "{url}: {e}");
        assert!(e.to_string().contains("--data"), "{e}");
        assert!(fx.stored().is_empty());
    }
    let header = fx.write("t/header.json", r#"{"name": "T"}"#);
    let e = fx.store().import(&header, None).unwrap_err();
    assert!(matches!(e, TableError::NoDataUrl), "{e}");
}

#[test]
fn a_link_on_the_way_to_the_data_is_refused() {
    let fx = Fixture::new();
    let outside = fx.write("outside/data.json", &data_text(&[("1", A)]));
    let header = fx.write("t/header.json", &header_text("T", "data.json"));
    if link(&outside, &header.with_file_name("data.json")).is_none() {
        println!("skipped: this system does not allow creating file links");
        return;
    }
    let e = fx.store().import(&header, None).unwrap_err();
    assert!(matches!(e, TableError::DataUrlLink { .. }), "{e}");
    assert!(e.to_string().contains("--data"), "{e}");

    let header = fx.write("u/header.json", &header_text("T", "sub/data.json"));
    if link(outside.parent().unwrap(), &header.with_file_name("sub")).is_none() {
        println!("skipped: this system does not allow creating folder links");
        return;
    }
    let e = fx.store().import(&header, None).unwrap_err();
    assert!(matches!(e, TableError::DataUrlLink { .. }), "{e}");

    let linked = fx.dir.path().join("in").join("linked.json");
    link(&outside, &linked).unwrap();
    let plain = fx.write("v/header.json", &header_text("T", "x.json"));
    let e = fx.store().import(&plain, Some(&linked)).unwrap_err();
    assert!(matches!(e, TableError::Link(_)), "{e}");
    assert!(fx.stored().is_empty());
}

#[test]
fn a_file_over_16_mib_is_refused_and_nothing_written() {
    let fx = Fixture::new();
    let header = fx.write("header.json", &header_text("T", "data.json"));
    let mut text = data_text(&[("1", A)]);
    text.push_str(&" ".repeat(usize::try_from(MAX_FILE_BYTES).unwrap() + 1 - text.len()));
    let big = fx.write("data.json", &text);
    let e = fx.store().import(&header, None).unwrap_err();
    assert!(matches!(e, TableError::TooLarge(p) if p == big));
    assert!(fx.stored().is_empty());
    text.pop();
    fx.write("data.json", &text);
    fx.store().import(&header, None).unwrap();
}

#[test]
fn more_than_65536_entries_are_refused_and_nothing_written() {
    let fx = Fixture::new();
    let header = fx.write("header.json", &header_text("T", "data.json"));
    let entry = format!(r#"{{"level":"1","md5":"{A}"}}"#);
    let items = |n: usize| format!("[{}]", vec![entry.as_str(); n].join(","));
    fx.write("data.json", &items(MAX_ENTRIES + 1));
    let e = fx.store().import(&header, None).unwrap_err();
    assert!(matches!(e, TableError::TooManyEntries(Input::Data)), "{e}");
    assert!(fx.stored().is_empty());
    fx.write("data.json", &items(MAX_ENTRIES));
    fx.store().import(&header, None).unwrap();

    let order = format!("[{}]", vec!["1"; MAX_ENTRIES + 1].join(","));
    let long = format!(r#"{{"name": "T", "level_order": {order}}}"#);
    assert!(matches!(
        Header::parse(long.as_bytes()),
        Err(TableError::TooManyEntries(Input::Header))
    ));
}

#[test]
fn a_65th_table_is_refused_and_nothing_written() {
    let fx = Fixture::new();
    let data = fx.write("data.json", &data_text(&[("1", A)]));
    let store = fx.store();
    for i in 0..MAX_TABLES {
        let header = fx.write("header.json", &header_text(&format!("T{i}"), "data.json"));
        store.import(&header, Some(&data)).unwrap();
    }
    let header = fx.write("header.json", &header_text("One more", "data.json"));
    let e = store.import(&header, Some(&data)).unwrap_err();
    assert!(matches!(e, TableError::TooManyTables), "{e}");
    assert_eq!(fx.stored().len(), MAX_TABLES);
    let header = fx.write("header.json", &header_text("T0", "data.json"));
    assert!(store.import(&header, Some(&data)).unwrap().replaced);
}

#[test]
fn a_stored_table_of_another_version_is_refused() {
    let fx = Fixture::new();
    let header = fx.write("header.json", &header_text("T", "data.json"));
    fx.write("data.json", &data_text(&[("1", A)]));
    let store = fx.store();
    store.import(&header, None).unwrap();
    let file = fx.stored().remove(0);
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("\"version\":1", "\"version\":2")).unwrap();
    let loaded = store.load();
    assert!(loaded.tables.is_empty());
    assert!(
        matches!(&loaded.errors[..], [TableError::Version { found: 2, .. }]),
        "{:?}",
        loaded.errors
    );
}

#[test]
fn an_md5_that_is_not_32_hex_digits_is_skipped() {
    let header = Header::parse(br#"{"name": "T"}"#).unwrap();
    let parsed = header
        .with_data(
            format!(
                r#"[{{"level": "1", "md5": "+123456789abcdef0123456789abcdef"}},
                   {{"level": "1", "md5": "0x23456789abcdef0123456789abcdef"}},
                   {{"level": "1", "md5": "{A}"}}]"#
            )
            .as_bytes(),
        )
        .unwrap();
    assert_eq!(parsed.skipped, 2);
    assert_eq!(parsed.table.levels[0].md5s, [md5(A)]);
}

#[test]
fn a_table_past_its_stored_bound_is_refused_and_the_one_it_replaces_kept() {
    let fx = Fixture::new();
    let name = format!("T{}", "x".repeat(9 << 20));
    let header = fx.write("header.json", &header_text(&name, "data.json"));
    fx.write("data.json", &data_text(&[("1", A)]));
    let store = fx.store();
    let kept = store.import(&header, None).unwrap().table;
    let levels: Vec<String> = (0..4_000)
        .map(|i| format!("{i:04}{}", "l".repeat(2_200)))
        .collect();
    let entries: Vec<(&str, &str)> = levels.iter().map(|l| (l.as_str(), B)).collect();
    fx.write("data.json", &data_text(&entries));
    let e = store.import(&header, None).unwrap_err();
    assert!(matches!(e, TableError::StoredTooLarge), "{e}");
    let loaded = store.load();
    assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
    assert_eq!(loaded.tables, [kept]);
}

#[test]
fn a_table_of_more_levels_than_selection_lists_is_refused() {
    let fx = Fixture::new();
    let header = fx.write("header.json", &header_text("T", "data.json"));
    let entries = [("1", A), ("2", A), ("3", A), ("4", A)];
    fx.write("data.json", &data_text(&entries));
    let e = fx.store_of(3).import(&header, None).unwrap_err();
    assert!(matches!(e, TableError::TooManyLevels(3)), "{e}");
    assert!(fx.stored().is_empty());
    fx.write("data.json", &data_text(&entries[..3]));
    fx.store_of(3).import(&header, None).unwrap();
}

#[test]
fn concurrent_imports_keep_at_most_64_tables() {
    let fx = Fixture::new();
    let data = fx.write("data.json", &data_text(&[("1", A)]));
    let store = fx.store();
    for i in 0..MAX_TABLES - 1 {
        let header = fx.write("header.json", &header_text(&format!("T{i}"), "data.json"));
        store.import(&header, Some(&data)).unwrap();
    }
    let headers: Vec<PathBuf> = (0..8)
        .map(|i| {
            fx.write(
                &format!("h{i}.json"),
                &header_text(&format!("New {i}"), "x.json"),
            )
        })
        .collect();
    let barrier = std::sync::Barrier::new(headers.len());
    let results: Vec<Result<Imported, TableError>> = std::thread::scope(|s| {
        let runs: Vec<_> = headers
            .iter()
            .map(|header| {
                let (store, data, barrier) = (&store, &data, &barrier);
                s.spawn(move || {
                    barrier.wait();
                    store.import(header, Some(data))
                })
            })
            .collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect()
    });
    let stored = results.iter().filter(|r| r.is_ok()).count();
    assert_eq!(stored, 1, "{results:?}");
    assert!(
        results
            .iter()
            .filter_map(|r| r.as_ref().err())
            .all(|e| matches!(e, TableError::TooManyTables)),
        "{results:?}"
    );
    assert_eq!(fx.stored().len(), MAX_TABLES);
    assert_eq!(store.load().tables.len(), MAX_TABLES);
}

#[test]
fn an_import_keeps_an_existing_lock_files_bytes() {
    let fx = Fixture::new();
    let tables = fx.dir.path().join("data").join("tables");
    fs::create_dir_all(&tables).unwrap();
    fs::write(tables.join("tables.lock"), "kept").unwrap();
    let header = fx.write("header.json", &header_text("T", "data.json"));
    fx.write("data.json", &data_text(&[("1", A)]));
    fx.store().import(&header, None).unwrap();
    assert_eq!(
        fs::read_to_string(tables.join("tables.lock")).unwrap(),
        "kept"
    );
}

#[test]
fn a_linked_lock_file_is_refused_and_its_target_kept() {
    let fx = Fixture::new();
    let tables = fx.dir.path().join("data").join("tables");
    fs::create_dir_all(&tables).unwrap();
    let target = fx.write("other.txt", "kept");
    let lock = tables.join("tables.lock");
    if link(&target, &lock).is_none() {
        println!("skipped: this system does not allow creating file links");
        return;
    }
    let header = fx.write("header.json", &header_text("T", "data.json"));
    fx.write("data.json", &data_text(&[("1", A)]));
    let e = fx.store().import(&header, None).unwrap_err();
    assert!(matches!(&e, TableError::Link(p) if *p == lock), "{e}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "kept");
    assert!(fx.stored().is_empty());
}
