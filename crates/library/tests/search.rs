//! Searching and sorting self-made chart files scanned from a temporary
//! folder.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use library::{ChartEntry, Library, Opened, ScanOptions, Search, Sort};
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("search")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        let root = dir.path().join("songs");
        fs::create_dir_all(&root).unwrap();
        Self { dir, root }
    }

    fn db(&self) -> PathBuf {
        self.dir.path().join("library.db")
    }

    /// Writes a chart whose header holds `lines`, each `NAME value`.
    fn chart(&self, relative: &str, lines: &[&str]) -> PathBuf {
        // An invisible key 6 object: listed, with no note to judge.
        let mut text = String::from("#PLAYER 1\n#00138:01\n");
        for line in lines {
            text.push('#');
            text.push_str(line);
            text.push('\n');
        }
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn scanned(&self) -> Library {
        let (lib, _) = Library::open(&self.db()).unwrap();
        scan(&lib, std::slice::from_ref(&self.root));
        lib
    }
}

fn scan(lib: &Library, roots: &[PathBuf]) {
    lib.scan(roots, ScanOptions::default())
        .unwrap()
        .finish()
        .unwrap();
}

fn search_limited(
    lib: &Library,
    text: &str,
    sort: Sort,
    by_folder: bool,
    limit: usize,
) -> Vec<ChartEntry> {
    lib.search(&Search {
        text,
        sort,
        by_folder,
        limit,
    })
    .unwrap()
}

fn search(lib: &Library, text: &str, sort: Sort, by_folder: bool) -> Vec<PathBuf> {
    search_limited(lib, text, sort, by_folder, usize::MAX)
        .into_iter()
        .map(|c| c.path)
        .collect()
}

/// The titles `text` finds, sorted.
fn found(lib: &Library, text: &str) -> Vec<String> {
    let mut titles: Vec<String> = search_limited(lib, text, Sort::Title, false, usize::MAX)
        .into_iter()
        .map(|c| c.header.title.unwrap_or_default())
        .collect();
    titles.sort();
    titles
}

fn titles(list: &[&str]) -> Vec<String> {
    let mut titles: Vec<String> = list.iter().map(|&t| t.to_owned()).collect();
    titles.sort();
    titles
}

#[test]
fn search_folds_width_and_kana() {
    let fx = Fixture::new();
    fx.chart("a.bms", &["TITLE ＢＥＡＴ　テスト"]);
    fx.chart("b.bms", &["TITLE ﾃｽﾄ ｶﾞｰﾙ"]);
    fx.chart("c.bms", &["TITLE てすと", "ARTIST Ｍａｋｅｒ"]);
    fx.chart("d.bms", &["TITLE Other"]);
    let lib = fx.scanned();

    let all_test = titles(&["ＢＥＡＴ　テスト", "ﾃｽﾄ ｶﾞｰﾙ", "てすと"]);
    for query in ["テスト", "てすと", "ﾃｽﾄ", "テす"] {
        assert_eq!(found(&lib, query), all_test, "query {query}");
    }
    // No transliteration.
    assert_eq!(found(&lib, "tesuto"), Vec::<String>::new());
    assert_eq!(found(&lib, "beat"), titles(&["ＢＥＡＴ　テスト"]));
    assert_eq!(found(&lib, "Beat テ"), titles(&["ＢＥＡＴ　テスト"]));
    // Half-width voiced kana composes under NFKC.
    assert_eq!(found(&lib, "がーる"), titles(&["ﾃｽﾄ ｶﾞｰﾙ"]));
    assert_eq!(found(&lib, "ガー"), titles(&["ﾃｽﾄ ｶﾞｰﾙ"]));
    // The artist is searched as well.
    assert_eq!(found(&lib, "MAKER"), titles(&["てすと"]));
    assert_eq!(found(&lib, "ma"), titles(&["てすと"]));
}

/// A two-character kanji query (the `LIKE` path) matches only the fields
/// holding both characters together, not one sharing the second.
#[test]
fn a_two_kanji_query_needs_both_characters() {
    let fx = Fixture::new();
    fx.chart("a.bms", &["TITLE 門", "GENRE テスト[魔界入口]"]);
    fx.chart("b.bms", &["TITLE 冥界の門"]);
    fx.chart("c.bms", &["TITLE 冥", "SUBTITLE 界"]);
    let lib = fx.scanned();
    assert_eq!(found(&lib, "冥界"), titles(&["冥界の門"]));
    assert_eq!(found(&lib, "魔界"), titles(&["門"]));
    assert_eq!(found(&lib, "界"), titles(&["門", "冥界の門", "冥"]));
}

#[test]
fn search_is_literal_for_punctuation_quotes_and_wildcards() {
    let fx = Fixture::new();
    let all = [
        "a-b",
        r#"say "hi""#,
        "100%",
        "a_b",
        "ＡＢＣあいう",
        "abcアイウ",
        // Decoys that an operator, a wildcard or a dropped quote would find.
        "ab",
        "a b",
        "say hi",
        "1000",
        "axb",
        "aab",
    ];
    for (i, title) in all.iter().enumerate() {
        fx.chart(&format!("{i:02}.bms"), &[&format!("TITLE {title}")]);
    }
    let lib = fx.scanned();
    let cases: [(&str, &[&str]); 9] = [
        ("a-b", &["a-b"]),
        (r#"say "hi""#, &[r#"say "hi""#]),
        ("100%", &["100%"]),
        ("a_b", &["a_b"]),
        ("ＡＢＣあいう", &["ＡＢＣあいう", "abcアイウ"]),
        // Shorter queries go through `LIKE`.
        ("%", &["100%"]),
        ("0%", &["100%"]),
        ("_", &["a_b"]),
        ("\"", &[r#"say "hi""#]),
    ];
    for (query, expected) in cases {
        assert_eq!(found(&lib, query), titles(expected), "query {query}");
    }
    assert_eq!(found(&lib, "").len(), all.len(), "an empty query finds all");
}

#[test]
fn control_characters_are_dropped_from_headers_and_queries() {
    let fx = Fixture::new();
    fx.chart("0.bms", &["TITLE head\0tail"]);
    fx.chart("1.bms", &["TITLE ab"]);
    fx.chart("2.bms", &["TITLE other"]);
    let lib = fx.scanned();
    // A header's NUL is dropped: text on both sides of it is found, short
    // or long, and so is text across it.
    for query in ["tail", "ta", "l", "dtai", "head"] {
        assert_eq!(
            found(&lib, query),
            titles(&["head\0tail"]),
            "query {query:?}"
        );
    }
    // A query's control characters are dropped too: one of nothing else
    // finds every chart, and one with text finds that text.
    for query in ["\0", "\0\u{1F}\n"] {
        assert_eq!(found(&lib, query).len(), 3, "query {query:?}");
    }
    for query in ["a\0b", "a\u{1F}b", "\0ab\0"] {
        assert_eq!(found(&lib, query), titles(&["ab"]), "query {query:?}");
    }
    assert_eq!(found(&lib, "he\0ad\0ta"), titles(&["head\0tail"]));
}

#[test]
fn a_control_between_a_base_and_its_mark_does_not_keep_them_apart() {
    let fx = Fixture::new();
    // Half-width カ and voiced mark compose under NFKC unless a control
    // stands between them.
    fx.chart("0.bms", &["TITLE ｶ\0ﾞab"]);
    fx.chart("1.bms", &["TITLE ギャ"]);
    let lib = fx.scanned();
    // Short (`LIKE`) and long (FTS5) queries without the control.
    for query in ["ガa", "がab", "ｶﾞab"] {
        assert_eq!(found(&lib, query), titles(&["ｶ\0ﾞab"]), "query {query:?}");
    }
    // A query with a control between base and mark finds composed text.
    for query in ["ｷ\u{1}ﾞ", "ｷ\u{1}ﾞｬ"] {
        assert_eq!(found(&lib, query), titles(&["ギャ"]), "query {query:?}");
    }
    for query in ["ｶ\u{1}ﾞa", "ｶ\u{1}ﾞab"] {
        assert_eq!(found(&lib, query), titles(&["ｶ\0ﾞab"]), "query {query:?}");
    }
}

#[test]
fn long_query_requires_exact_containment() {
    let fx = Fixture::new();
    // The trigram tokenizer reads U+FFFE as U+FFFD; these sort first.
    for i in 0..3 {
        fx.chart(&format!("{i}.bms"), &["TITLE a\u{FFFD}b"]);
    }
    fx.chart("9.bms", &["TITLE xa\u{FFFE}by"]);
    let lib = fx.scanned();
    assert_eq!(found(&lib, "a\u{FFFE}b"), titles(&["xa\u{FFFE}by"]));
    // The limit counts only exact matches.
    let first = search_limited(&lib, "a\u{FFFE}b", Sort::Title, false, 1);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].header.title.as_deref(), Some("xa\u{FFFE}by"));
    assert_eq!(found(&lib, "a\u{FFFD}b").len(), 3);
}

#[test]
fn short_query_matches_substring() {
    let fx = Fixture::new();
    fx.chart("a.bms", &["TITLE Alpha", "SUBTITLE x"]);
    fx.chart("b.bms", &["TITLE Beta", "GENRE Lp Rock"]);
    fx.chart("c.bms", &["TITLE ガンマ"]);
    fx.chart("d.bms", &["TITLE Delta", "SUBARTIST ey"]);
    let lib = fx.scanned();
    assert_eq!(found(&lib, "lp"), titles(&["Alpha", "Beta"]));
    assert_eq!(found(&lib, "ンマ"), titles(&["ガンマ"]));
    assert_eq!(found(&lib, "ん"), titles(&["ガンマ"]));
    assert_eq!(found(&lib, "T"), titles(&["Beta", "Delta"]));
    assert_eq!(found(&lib, "ey"), titles(&["Delta"]));
    // No match spans two fields: the title's end and the subtitle.
    assert_eq!(found(&lib, "ax"), Vec::<String>::new());
    assert_eq!(found(&lib, "hax"), Vec::<String>::new());
    assert_eq!(found(&lib, "x"), titles(&["Alpha"]));
}

#[test]
fn sort_by_title_is_normalized_with_untitled_last() {
    let fx = Fixture::new();
    let beta = fx.chart("1.bms", &["TITLE beta"]);
    let alpha_b = fx.chart("3.bms", &["TITLE alpha"]);
    let alpha_a = fx.chart("2.bms", &["TITLE Alpha"]);
    let alpha2 = fx.chart("4.bms", &["TITLE ａｌｐｈａ２"]);
    let untitled = fx.chart("0.bms", &["ARTIST Nobody"]);
    let kana = fx.chart("5.bms", &["TITLE カ"]);
    let hira = fx.chart("6.bms", &["TITLE か"]);
    let lib = fx.scanned();
    assert_eq!(
        search(&lib, "", Sort::Title, false),
        [alpha_a, alpha_b, alpha2, beta, kana, hira, untitled]
    );
}

#[test]
fn sort_by_artist_then_title_with_no_artist_last() {
    let fx = Fixture::new();
    let b = fx.chart("0.bms", &["TITLE One", "ARTIST b"]);
    let a_two = fx.chart("1.bms", &["TITLE Two", "ARTIST Ａ"]);
    let a_one = fx.chart("2.bms", &["TITLE One", "ARTIST a"]);
    let none = fx.chart("3.bms", &["TITLE Zero"]);
    let lib = fx.scanned();
    assert_eq!(
        search(&lib, "", Sort::Artist, false),
        [a_one, a_two, b, none]
    );
}

/// Levels that read as integers (an optional sign and ASCII digits, within
/// `i32`) by their value, equal values by their text; then other text,
/// longer digit strings and other scripts' digits included; then none.
#[test]
fn sort_by_level_integers_then_text_then_none() {
    let fx = Fixture::new();
    let twelve = fx.chart("0.bms", &["TITLE a", "PLAYLEVEL 12"]);
    let two = fx.chart("1.bms", &["TITLE b", "PLAYLEVEL 2"]);
    let seven_b = fx.chart("2.bms", &["TITLE b", "PLAYLEVEL 7"]);
    let seven_a = fx.chart("3.bms", &["TITLE a", "PLAYLEVEL 07"]);
    let star = fx.chart("4.bms", &["TITLE a", "PLAYLEVEL ★3"]);
    let question = fx.chart("5.bms", &["TITLE a", "PLAYLEVEL ?"]);
    let none = fx.chart("6.bms", &["TITLE a"]);
    // Past `i32`, so text, as the level they show is 0.
    let over_b = fx.chart("7.bms", &["TITLE a", "PLAYLEVEL 10000000000000000000"]);
    let over_a = fx.chart("8.bms", &["TITLE b", "PLAYLEVEL 9223372036854775808"]);
    let over_a0 = fx.chart("9.bms", &["TITLE c", "PLAYLEVEL 0009223372036854775808"]);
    let zero = fx.chart("10.bms", &["TITLE b", "PLAYLEVEL 0"]);
    let zero0 = fx.chart("11.bms", &["TITLE a", "PLAYLEVEL 00"]);
    let minus = fx.chart("12.bms", &["TITLE a", "PLAYLEVEL -1"]);
    let minus_twelve = fx.chart("13.bms", &["TITLE a", "PLAYLEVEL -12"]);
    let minus_zero = fx.chart("14.bms", &["TITLE a", "PLAYLEVEL -0"]);
    let under = fx.chart("15.bms", &["TITLE a", "PLAYLEVEL -2147483649"]);
    let plus_three = fx.chart("16.bms", &["TITLE a", "PLAYLEVEL +3"]);
    let max = fx.chart("17.bms", &["TITLE a", "PLAYLEVEL 2147483647"]);
    let past = fx.chart("18.bms", &["TITLE a", "PLAYLEVEL 2147483648"]);
    let signs = fx.chart("19.bms", &["TITLE a", "PLAYLEVEL +-1"]);
    let fullwidth = fx.chart("20.bms", &["TITLE a", "PLAYLEVEL \u{FF11}\u{FF12}"]);
    let lib = fx.scanned();
    assert_eq!(
        search(&lib, "", Sort::Level, false),
        [
            minus_twelve,
            minus,
            minus_zero,
            zero,
            zero0,
            two,
            plus_three,
            seven_a,
            seven_b,
            twelve,
            max,
            // The text by its bytes.
            signs,
            under,
            over_a0,
            over_b,
            past,
            over_a,
            question,
            star,
            fullwidth,
            none
        ]
    );
}

#[test]
fn sort_by_modified_is_newest_first() {
    let fx = Fixture::new();
    let base = SystemTime::now() - Duration::from_secs(3600);
    let at = |relative: &str, secs: u64| {
        let path = fx.chart(relative, &["TITLE t"]);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(base + Duration::from_secs(secs))
            .unwrap();
        path
    };
    let old = at("0.bms", 0);
    let new = at("1.bms", 20);
    let mid_b = at("3.bms", 10);
    let mid_a = at("2.bms", 10);
    let lib = fx.scanned();
    assert_eq!(
        search(&lib, "", Sort::Modified, false),
        [new, mid_a, mid_b, old]
    );
}

#[test]
fn grouping_orders_folders_then_the_sort_key() {
    let fx = Fixture::new();
    let b_a = fx.chart("b/x.bms", &["TITLE A"]);
    let a_c = fx.chart("a/y.bms", &["TITLE C"]);
    let a_b = fx.chart("a/z.bms", &["TITLE B"]);
    let a_sub = fx.chart("a/sub/w.bms", &["TITLE A"]);
    let lib = fx.scanned();
    assert_eq!(
        search(&lib, "", Sort::Title, true),
        [a_b.clone(), a_c.clone(), a_sub.clone(), b_a.clone()]
    );
    assert_eq!(search(&lib, "", Sort::Title, false), [a_sub, b_a, a_b, a_c]);
}

#[test]
fn limit_bounds_the_results() {
    let fx = Fixture::new();
    let paths: Vec<PathBuf> = (0..5)
        .map(|i| fx.chart(&format!("{i}.bms"), &[&format!("TITLE Song {i}")]))
        .collect();
    let lib = fx.scanned();
    let first = |text, limit| -> Vec<PathBuf> {
        search_limited(&lib, text, Sort::Title, false, limit)
            .into_iter()
            .map(|c| c.path)
            .collect()
    };
    for text in ["", "s", "song"] {
        assert_eq!(first(text, 2), paths[..2], "query {text}");
        assert_eq!(first(text, 0), Vec::<PathBuf>::new());
        // The largest limit allocates only for the rows there are.
        assert_eq!(first(text, usize::MAX), paths);
    }
}

#[test]
fn rescan_changes_and_removals_update_the_search() {
    let fx = Fixture::new();
    fx.chart("kept.bms", &["TITLE Kept Song"]);
    let gone = fx.chart("gone.bms", &["TITLE Gone Song"]);
    let changed = fx.chart("changed.bms", &["TITLE Old Title"]);
    let other = fx.dir.path().join("other");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("o.bms"), "#TITLE Other Root\n#00138:01\n").unwrap();
    let (lib, _) = Library::open(&fx.db()).unwrap();
    scan(&lib, &[fx.root.clone(), other]);
    assert_eq!(found(&lib, "song"), titles(&["Gone Song", "Kept Song"]));
    assert_eq!(found(&lib, "other root"), titles(&["Other Root"]));

    fs::remove_file(&gone).unwrap();
    fs::write(&changed, "#TITLE New Title, longer\n#00138:01\n").unwrap();
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(found(&lib, "song"), titles(&["Kept Song"]));
    assert_eq!(found(&lib, "old title"), Vec::<String>::new());
    assert_eq!(found(&lib, "new title"), titles(&["New Title, longer"]));
    assert_eq!(found(&lib, "other root"), Vec::<String>::new());
    assert_eq!(found(&lib, "ol"), Vec::<String>::new());

    // The index itself holds no entry of a removed or replaced text.
    let raw = rusqlite::Connection::open(fx.db()).unwrap();
    let indexed = |phrase: &str| -> i64 {
        raw.query_row(
            "SELECT count(*) FROM charts_fts WHERE charts_fts MATCH ?1",
            [phrase],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(indexed("\"gone\""), 0);
    assert_eq!(indexed("\"old title\""), 0);
    assert_eq!(indexed("\"other root\""), 0);
    assert_eq!(indexed("\"song\""), 1);
    raw.execute(
        "INSERT INTO charts_fts (charts_fts, rank) VALUES ('integrity-check', 1)",
        [],
    )
    .unwrap();
}

#[test]
fn a_query_reads_committed_rows_without_waiting_for_the_writer() {
    let fx = Fixture::new();
    fx.chart("a.bms", &["TITLE Committed"]);
    let lib = fx.scanned();
    let writer = rusqlite::Connection::open(fx.db()).unwrap();
    writer
        .execute_batch(
            "BEGIN IMMEDIATE;
             INSERT INTO charts (root, path, size, mtime_ns, sha256, md5, title, norm_text,
                 folder, mode, random, bga, loader, difficulty_level)
                 SELECT id, 'pending.bms', 0, 0, zeroblob(32), zeroblob(16), 'Pending', 'pending',
                     '', 0, 0, 0, 0, 0
                 FROM roots;",
        )
        .unwrap();
    let started = Instant::now();
    assert_eq!(found(&lib, "pending"), Vec::<String>::new());
    assert_eq!(found(&lib, "pe"), Vec::<String>::new());
    assert_eq!(found(&lib, ""), titles(&["Committed"]));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "it did not wait"
    );
    writer.execute_batch("COMMIT").unwrap();
    assert_eq!(found(&lib, "pending"), titles(&["Pending"]));
}

impl Fixture {
    /// Writes a chart of exactly `text` under the root.
    fn file(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    /// A listed chart of this title.
    fn listed(&self, relative: &str, title: &str) -> PathBuf {
        self.file(relative, &format!("#TITLE {title}\n#00138:01\n"))
    }
}

/// Only 7-key charts are listed, by every filter and order; the index and the
/// bests keep every chart.
#[test]
fn only_seven_key_charts_are_listed() {
    let fx = Fixture::new();
    let seven = fx.file("seven.bms", "#TITLE Song here\n#00118:01\n");
    fx.file("five.bms", "#TITLE Song here\n#00111:01\n");
    fx.file("header.bms", "#TITLE Song here\n");
    fx.file("two.bms", "#TITLE Song here\n#00118:01\n#00121:01\n");
    fx.file("four.bms", "#TITLE Song here\n#00118:01\n#00141:01\n");
    let lib = fx.scanned();
    let path: &Path = &seven;
    for sort in [Sort::Title, Sort::Artist, Sort::Level, Sort::Modified] {
        for by_folder in [false, true] {
            // Every chart, a phrase and a short query.
            for text in ["", "song here", "so"] {
                assert_eq!(search(&lib, text, sort, by_folder), [path], "{text:?}");
            }
        }
    }
    assert_eq!(lib.charts().unwrap().len(), 5);
    assert_eq!(lib.unlisted().unwrap(), 4);
    let top = lib.top().unwrap();
    assert_eq!(top[0].charts, 1);
    let level = lib.level(&top[0].key, Sort::Title, 10).unwrap();
    let listed: Vec<&Path> = level.charts.iter().map(|c| c.path.as_path()).collect();
    assert_eq!(listed, [path]);
}

/// Top's one root's key, and its level.
fn root_level(lib: &Library) -> (library::FolderKey, library::Level) {
    let top = lib.top().unwrap();
    assert_eq!(top.len(), 1);
    let key = top[0].key.clone();
    let level = lib.level(&key, Sort::Title, 100).unwrap();
    (key, level)
}

/// The names and counts of a level's folder rows.
fn rows(level: &library::Level) -> Vec<(&str, u64)> {
    level
        .folders
        .iter()
        .map(|f| (f.name.as_str(), f.charts))
        .collect()
}

fn chart_titles(level: &library::Level) -> Vec<&str> {
    level
        .charts
        .iter()
        .map(|c| c.header.title.as_deref().unwrap_or_default())
        .collect()
}

/// A level by the table of design.md "Play Lifecycle", Selection: a song
/// folder has no row and its charts are its parent's.
#[test]
fn a_song_folder_has_no_level_and_its_charts_are_its_parents() {
    let fx = Fixture::new();
    // In a shard: two song folders, their charts in one order.
    fx.listed("shard/song1/a.bms", "b");
    fx.listed("shard/song1/b.bms", "d");
    fx.listed("shard/song2/c.bms", "c");
    // A root's direct chart, and a song folder directly under the root.
    fx.listed("direct.bms", "e");
    fx.listed("song0/x.bms", "a");
    // Nested: the leaf flattens once, its parent stays a row.
    fx.listed("outer/inner/n.bms", "n");
    // Mixed: its own charts, its song folder's, and a row for what is deeper.
    fx.listed("mixed/own.bms", "o");
    fx.listed("mixed/sub/s.bms", "s");
    fx.listed("mixed/deep/er/z.bms", "z");
    // Hidden charts: no row, no level, and they do not make a subfolder.
    fx.file("hidden/five.bms", "#TITLE h\n#00111:01\n");
    fx.listed("song3/y.bms", "y");
    fx.file("song3/below/five.bms", "#TITLE h\n#00111:01\n");
    let lib = fx.scanned();

    let (_, root) = root_level(&lib);
    assert_eq!(
        rows(&root),
        [("mixed", 3), ("outer", 1), ("shard", 3)],
        "by name, counts at any depth"
    );
    assert_eq!(chart_titles(&root), ["a", "e", "y"]);
    assert!(!root.more);

    let child = |level: &library::Level, name: &str| {
        let key = &level.folders.iter().find(|f| f.name == name).unwrap().key;
        lib.level(key, Sort::Title, 100).unwrap()
    };
    let shard = child(&root, "shard");
    assert!(shard.folders.is_empty());
    assert_eq!(chart_titles(&shard), ["b", "c", "d"], "one list, by title");
    let outer = child(&root, "outer");
    assert!(outer.folders.is_empty());
    assert_eq!(chart_titles(&outer), ["n"]);
    let mixed = child(&root, "mixed");
    assert_eq!(rows(&mixed), [("deep", 1)]);
    assert_eq!(chart_titles(&mixed), ["o", "s"]);
    assert_eq!(chart_titles(&child(&mixed, "deep")), ["z"]);
}

/// A folder's identity is its path: equal titles in two folders stay two
/// folders' charts, and its charts' titles need not be alike.
#[test]
fn a_title_groups_nothing() {
    let fx = Fixture::new();
    fx.listed("shard/one/a.bms", "same");
    fx.listed("shard/one/b.bms", "zzz");
    fx.listed("shard/two/c.bms", "same");
    let lib = fx.scanned();
    let (_, root) = root_level(&lib);
    assert_eq!(rows(&root), [("shard", 3)]);
    let shard = lib.level(&root.folders[0].key, Sort::Title, 100).unwrap();
    let names: Vec<_> = shard
        .charts
        .iter()
        .map(|c| c.path.file_name().unwrap().to_str().unwrap())
        .collect();
    // Ties by path; another folder's chart between one folder's.
    assert_eq!(names, ["a.bms", "c.bms", "b.bms"]);
}

/// A sibling sharing a folder's text as a prefix is no child of it.
#[test]
fn a_level_leaves_out_a_sibling_sharing_its_prefix() {
    let fx = Fixture::new();
    fx.listed("a/in/x.bms", "x");
    fx.listed("a b/y.bms", "y");
    fx.listed("a]/z.bms", "z");
    fx.listed("a0/w.bms", "w");
    let lib = fx.scanned();
    let (_, root) = root_level(&lib);
    assert_eq!(rows(&root), [("a", 1)]);
    assert_eq!(chart_titles(&root), ["w", "y", "z"]);
    let a = lib.level(&root.folders[0].key, Sort::Title, 100).unwrap();
    assert_eq!(chart_titles(&a), ["x"]);
}

/// A level past its limit lists the first rows and says so, folders first.
#[test]
fn a_level_stops_at_its_limit() {
    let fx = Fixture::new();
    fx.listed("r1/deep/a.bms", "a");
    fx.listed("r2/deep/b.bms", "b");
    fx.listed("c.bms", "c");
    fx.listed("d.bms", "d");
    let lib = fx.scanned();
    let key = lib.top().unwrap()[0].key.clone();
    let of = |limit| lib.level(&key, Sort::Title, limit).unwrap();
    let all = of(4);
    assert_eq!(
        (all.folders.len(), all.charts.len(), all.more),
        (2, 2, false)
    );
    let cut = of(3);
    assert_eq!(
        (cut.folders.len(), cut.charts.len(), cut.more),
        (2, 1, true)
    );
    let none = of(1);
    assert_eq!(
        (none.folders.len(), none.charts.len(), none.more),
        (1, 0, true)
    );
}

/// A hidden chart sorting first takes no place under a limit: the limit counts
/// only listed charts, by every filter, and in a level.
#[test]
fn a_hidden_chart_takes_no_place_under_a_limit() {
    let fx = Fixture::new();
    fx.file("song/a.bms", "#TITLE aaa hit\n#00111:01\n");
    fx.file("song/b.bms", "#TITLE aab hit\n#00121:01\n#00118:01\n");
    fx.listed("song/z.bms", "zzz hit");
    let lib = fx.scanned();
    for text in ["", "hi", "hit"] {
        for sort in [Sort::Title, Sort::Artist, Sort::Level] {
            for by_folder in [false, true] {
                let list = search_limited(&lib, text, sort, by_folder, 1);
                let titles: Vec<_> = list.iter().map(|c| c.header.title.as_deref()).collect();
                assert_eq!(titles, [Some("zzz hit")], "{text:?} {sort:?} {by_folder}");
            }
        }
    }
    let key = lib.top().unwrap()[0].key.clone();
    let level = lib.level(&key, Sort::Title, 1).unwrap();
    assert_eq!(chart_titles(&level), ["zzz hit"]);
    assert!(!level.more);
}

/// Inserts listed charts (path, folder, title) under `root` directly: more
/// than a test's scan should write, in folders no temporary folder can spell.
fn insert_listed(db: &Path, root: &str, charts: &[(String, String, &str)]) {
    let mut conn = rusqlite::Connection::open(db).unwrap();
    let tx = conn.transaction().unwrap();
    tx.execute("INSERT INTO roots (path) VALUES (?1)", [root])
        .unwrap();
    {
        let mut insert = tx
            .prepare(
                "INSERT INTO charts (root, path, size, mtime_ns, sha256, md5, title, norm_text,
                     title_key, folder, mode, random, bga, loader, difficulty_level)
                 SELECT id, ?1, 0, 0, zeroblob(32), zeroblob(16), ?3, ?3, ?3, ?2, 0, 0, 0, 0, 0
                 FROM roots WHERE path = ?4",
            )
            .unwrap();
        for (path, folder, title) in charts {
            insert
                .execute(rusqlite::params![path, folder, title, root])
                .unwrap();
        }
    }
    tx.commit().unwrap();
}

/// A level's order is global over its song folders, however many there are:
/// here the first chart is in the last folder, past SQLite's limit on
/// parameters.
#[test]
fn a_levels_order_reaches_its_last_song_folder() {
    const FOLDERS: usize = 33_000;
    let fx = Fixture::new();
    let (lib, _) = Library::open(&fx.db()).unwrap();
    let sep = std::path::MAIN_SEPARATOR;
    let charts: Vec<_> = (0..FOLDERS)
        .map(|i| {
            let folder = format!("flat{sep}s{i:05}");
            let title = if i + 1 == FOLDERS { "A" } else { "Z" };
            (format!("{folder}{sep}c.bms"), folder, title)
        })
        .collect();
    insert_listed(&fx.db(), "flat", &charts);
    let top = lib.top().unwrap();
    assert_eq!(top[0].charts, FOLDERS as u64);
    let level = lib.level(&top[0].key, Sort::Title, 1).unwrap();
    assert_eq!(chart_titles(&level), ["A"]);
    assert!(level.more);
}

/// A root that ends in its separator, a drive's or a share's, may directly
/// hold charts: each is counted once and listed once.
#[test]
fn a_chart_at_a_drive_or_share_root_is_counted_once() {
    let sep = std::path::MAIN_SEPARATOR;
    for root in [
        format!("D:{sep}"),
        format!("{sep}{sep}server{sep}share{sep}"),
    ] {
        let fx = Fixture::new();
        let (lib, _) = Library::open(&fx.db()).unwrap();
        let chart = |folder: String, title: &'static str| {
            (format!("{folder}{sep}{title}.bms"), folder, title)
        };
        insert_listed(
            &fx.db(),
            &root,
            &[
                (format!("{root}direct.bms"), root.clone(), "direct"),
                chart(format!("{root}song"), "song"),
                chart(format!("{root}shard{sep}deep"), "deep"),
            ],
        );
        let top = lib.top().unwrap();
        assert_eq!(top.len(), 1, "{root}");
        assert_eq!(top[0].charts, 3, "{root}");
        let level = lib.level(&top[0].key, Sort::Title, 10).unwrap();
        assert_eq!(rows(&level), [("shard", 1)], "{root}");
        assert_eq!(chart_titles(&level), ["direct", "song"], "{root}");
        assert!(!level.more, "{root}");
    }
}

/// Spellings of one root are one stored root; two roots each list theirs; a
/// replaced root's rows go, and an unreadable one's stay.
#[test]
fn roots_are_stored_by_one_spelling() {
    let fx = Fixture::new();
    fx.listed("deep/er/a.bms", "a");
    let other = fx.dir.path().join("other");
    fs::create_dir_all(other.join("deep").join("er")).unwrap();
    fs::write(
        other.join("deep").join("er").join("o.bms"),
        "#TITLE o\n#00138:01\n",
    )
    .unwrap();
    let (lib, _) = Library::open(&fx.db()).unwrap();
    // A trailing separator.
    scan(&lib, &[fx.root.join("")]);
    let top = lib.top().unwrap();
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].key.path(), fx.root);
    assert_eq!(top[0].name, "songs");
    let plain = scan_read(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(plain, 0, "the same stored root: nothing is read again");
    #[cfg(windows)]
    {
        let slashes = PathBuf::from(fx.root.to_str().unwrap().replace('\\', "/"));
        assert_eq!(scan_read(&lib, &[slashes]), 0, "one spelling of the root");
    }
    // Two roots.
    scan(&lib, &[fx.root.clone(), other.clone()]);
    let top = lib.top().unwrap();
    let names: Vec<_> = top.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["other", "songs"]);
    let level = lib.level(&top[0].key, Sort::Title, 10).unwrap();
    assert_eq!(rows(&level), [("deep", 1)]);
    // Unreadable: its rows and its row stay.
    fs::rename(&other, fx.dir.path().join("moved")).unwrap();
    scan(&lib, &[fx.root.clone(), other.clone()]);
    assert_eq!(lib.top().unwrap().len(), 2);
    // Replaced: they go.
    scan(&lib, std::slice::from_ref(&fx.root));
    let top = lib.top().unwrap();
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].name, "songs");
}

fn scan_read(lib: &Library, roots: &[PathBuf]) -> u64 {
    lib.scan(roots, ScanOptions::default())
        .unwrap()
        .finish()
        .unwrap()
        .read
}

/// Schema 1 as it was created: `charts` without the search columns.
const SCHEMA_1: &str = "
    CREATE TABLE roots (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
    CREATE TABLE charts (
        id INTEGER PRIMARY KEY,
        root INTEGER NOT NULL REFERENCES roots(id),
        path TEXT NOT NULL UNIQUE,
        size INTEGER NOT NULL,
        mtime_ns INTEGER NOT NULL,
        sha256 BLOB NOT NULL,
        md5 BLOB NOT NULL,
        title TEXT, subtitle TEXT, artist TEXT, subartist TEXT, genre TEXT,
        playlevel TEXT, difficulty TEXT, bpm TEXT
    );
    CREATE INDEX charts_root ON charts(root);
    PRAGMA user_version = 1;";

#[test]
fn schema_1_is_rebuilt_and_searchable() {
    let fx = Fixture::new();
    fx.chart("a.bms", &["TITLE Alpha Song"]);
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        old.execute_batch(SCHEMA_1).unwrap();
        old.execute(
            "INSERT INTO roots (path) VALUES (?1)",
            [fx.root.to_str().unwrap()],
        )
        .unwrap();
        old.execute(
            "INSERT INTO charts (root, path, size, mtime_ns, sha256, md5, title)
             VALUES (1, 'stale.bms', 0, 0, x'', x'', 'Stale Song')",
            [],
        )
        .unwrap();
    }
    let (lib, opened) = Library::open(&fx.db()).unwrap();
    assert_eq!(opened, Opened::Rebuilt { old_version: 1 });
    assert_eq!(found(&lib, "song"), Vec::<String>::new());
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(found(&lib, "song"), titles(&["Alpha Song"]));
    assert_eq!(found(&lib, "so"), titles(&["Alpha Song"]));
    let path: &Path = &fx.root.join("a.bms");
    assert_eq!(search(&lib, "alpha", Sort::Title, false), [path]);
}

#[test]
fn the_md5_lookup_finds_only_listed_charts() {
    let fx = Fixture::new();
    let same = fx.chart("a/same.bms", &["TITLE Same"]);
    let copy = fx.root.join("b").join("copy.bms");
    fs::create_dir_all(copy.parent().unwrap()).unwrap();
    fs::copy(&same, &copy).unwrap();
    let other = fx.chart("c/other.bms", &["TITLE Other"]);
    let five = fx.root.join("five.bms");
    fs::write(&five, "#TITLE Five\n#00111:01\n").unwrap();
    let lib = fx.scanned();
    let md5 = |path: &Path| {
        lib.charts()
            .unwrap()
            .into_iter()
            .find(|c| c.path == path)
            .unwrap()
            .md5
    };
    let (same_md5, other_md5, five_md5) = (md5(&same), md5(&other), md5(&five));
    let unknown = [0xAB; 16];

    let found = lib
        .charts_by_md5(&[same_md5, five_md5, unknown], Sort::Title, 100)
        .unwrap();
    let mut paths: Vec<PathBuf> = found.charts.into_iter().map(|c| c.path).collect();
    paths.sort();
    assert_eq!(paths, [same.clone(), copy]);
    assert!(!found.more);
    let cut = lib.charts_by_md5(&[same_md5], Sort::Title, 1).unwrap();
    assert_eq!((cut.charts.len(), cut.more), (1, true));

    let counts = lib.listed_md5s().unwrap();
    assert_eq!(counts.get(&same_md5), Some(&2));
    assert_eq!(counts.get(&other_md5), Some(&1));
    assert_eq!(counts.get(&five_md5), None);
    assert_eq!(counts.len(), 2);
}
