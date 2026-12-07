//! Search and sort (design.md "Loading and Song Selection"): the normalized
//! text the scan stores with each chart, and the one statement a query runs.
//!
//! **Normalization.** [`normalize`] drops C0 control characters, then
//! applies NFKC, lowercases and folds katakana U+30A1-U+30F6 to hiragana,
//! the same way when indexing and when querying. Neither side holds NUL, at
//! which SQLite's `LIKE` and string parsing would stop.
//!
//! **Matching.** A query matches a chart when one of its title, subtitle,
//! artist, subartist or genre, normalized, contains the normalized query as
//! a substring. The fields are stored in `norm_text` joined by
//! [`SEPARATOR`], a C0 character no normalized query holds, so no match
//! spans two fields. A query of three or more characters (Unicode scalar
//! values after normalization, the unit of the trigram tokenizer) is one
//! FTS5 phrase, `"` doubled and the whole quoted, which finds the
//! candidates; `instr` then keeps those that contain the query exactly,
//! since the tokenizer maps U+FFFE and U+FFFF to U+FFFD. A shorter query is
//! a `LIKE` pattern with `\`, `%` and `_` escaped. A query that normalizes
//! to nothing matches every chart. SQLite's query syntax is never exposed.
//!
//! **Snapshot.** A query is one statement on the reader connection, so in
//! WAL mode it reads the last committed batch of a running scan and neither
//! waits for the writer nor holds it up.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{MAIN_SEPARATOR, MAIN_SEPARATOR_STR, PathBuf};
use std::rc::Rc;

use bms_parser::Header;
use rusqlite::types::Value;
use rusqlite::{Connection, ToSql, params};
use unicode_normalization::UnicodeNormalization as _;

use crate::ChartEntry;
use crate::db;

/// Joins the fields of `norm_text`: a C0 control character, which
/// [`normalize`] drops from the fields and from every query.
pub const SEPARATOR: char = '\u{1F}';

/// Normalized characters from which a query is an FTS5 phrase: the trigram
/// tokenizer matches nothing shorter.
const PHRASE_CHARS: usize = 3;

/// How results are ordered. Every order ends with the path, which is unique,
/// so it is total and the same on every query.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// By normalized title, in code point order; charts with no title last.
    #[default]
    Title,
    /// By normalized artist, then as [`Sort::Title`]; no artist last.
    Artist,
    /// By `#PLAYLEVEL`: a level that reads as an integer
    /// ([`bms_parser::header_integer`]) by its value, then any other level
    /// by its text, then no level; equal values by their text (`07` before
    /// `7`), then as [`Sort::Title`].
    Level,
    /// By file modification time, newest first.
    Modified,
}

/// A search of the library.
#[derive(Clone, Copy, Debug)]
pub struct Search<'a> {
    /// What to look for, as typed. Empty matches every chart.
    pub text: &'a str,
    /// The order.
    pub sort: Sort,
    /// Groups the charts by folder: folders by path, each in `sort` order.
    pub by_folder: bool,
    /// The most charts returned. Nothing is allocated for results that do
    /// not exist, so any value is safe.
    pub limit: usize,
}

/// `text` normalized for searching: C0 control characters dropped, then
/// NFKC, lowercase, and katakana U+30A1-U+30F6 folded to hiragana. The
/// controls go first, so one between a base and its combining mark does not
/// keep them from composing; none of the later steps makes one.
pub fn normalize(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\0'..='\u{1F}'))
        .nfkc()
        .flat_map(char::to_lowercase)
        .map(fold_kana)
        .collect()
}

/// Katakana U+30A1-U+30F6 to the hiragana 0x60 below it.
fn fold_kana(c: char) -> char {
    if ('\u{30A1}'..='\u{30F6}').contains(&c) {
        char::from_u32(u32::from(c) - 0x60).unwrap_or(c)
    } else {
        c
    }
}

/// The normalized values the scan stores beside a chart's header.
#[derive(Debug)]
pub struct Keys {
    /// The searched fields, joined by [`SEPARATOR`].
    pub text: String,
    /// The title's sort key.
    pub title: Option<String>,
    /// The artist's sort key.
    pub artist: Option<String>,
}

impl Keys {
    pub fn of(header: &Header) -> Self {
        let norm = |field: &Option<String>| field.as_deref().map(normalize);
        let title = norm(&header.title);
        let artist = norm(&header.artist);
        let (subtitle, subartist, genre) = (
            norm(&header.subtitle),
            norm(&header.subartist),
            norm(&header.genre),
        );
        let mut text = String::new();
        for (i, field) in [&title, &subtitle, &artist, &subartist, &genre]
            .into_iter()
            .enumerate()
        {
            if i > 0 {
                text.push(SEPARATOR);
            }
            text.push_str(field.as_deref().unwrap_or_default());
        }
        Self {
            text,
            title,
            artist,
        }
    }
}

/// How the rows are chosen.
#[derive(Debug, PartialEq, Eq)]
enum Filter {
    /// Every chart.
    All,
    /// `charts_fts MATCH ?1` with `phrase`, and `instr(norm_text, ?2)` with
    /// the normalized query `needle`.
    Phrase { phrase: String, needle: String },
    /// `norm_text LIKE ?1 ESCAPE '\'`, with this pattern.
    Like(String),
}

impl Filter {
    fn of(text: &str) -> Self {
        let norm = normalize(text);
        if norm.is_empty() {
            Self::All
        } else if norm.chars().count() >= PHRASE_CHARS {
            Self::Phrase {
                phrase: format!("\"{}\"", norm.replace('"', "\"\"")),
                needle: norm,
            }
        } else {
            let mut pattern = String::from("%");
            for c in norm.chars() {
                if matches!(c, '\\' | '%' | '_') {
                    pattern.push('\\');
                }
                pattern.push(c);
            }
            pattern.push('%');
            Self::Like(pattern)
        }
    }
}

/// The `ORDER BY` terms of `sort`, after the folder when grouping.
fn order(sort: Sort, by_folder: bool) -> String {
    let mut terms = String::new();
    if by_folder {
        terms.push_str("c.folder, ");
    }
    // The terms of the `charts_title` index, so the unfiltered title order
    // reads it rather than sorting every row.
    let by_title = "c.title_key IS NULL, c.title_key, c.path";
    match sort {
        Sort::Title => terms.push_str(by_title),
        Sort::Artist => {
            let _ = write!(terms, "c.artist_key NULLS LAST, {by_title}");
        }
        Sort::Level => {
            let _ = write!(
                terms,
                "CASE WHEN c.playlevel IS NULL THEN 2 WHEN c.level IS NULL THEN 1 ELSE 0 END, \
                 c.level, c.playlevel, {by_title}"
            );
        }
        Sort::Modified => terms.push_str("c.mtime_ns DESC, c.path"),
    }
    terms
}

/// Every listed chart, of [`candidates`], read the cheapest way for `sort`.
/// The title order walks `charts_title` and needs no sort. Grouped, each order
/// walks `charts_browse` folder by folder and sorts only within one, stopping
/// at the limit, where the planner would sort the whole library. The other
/// orders sort every listed chart whatever is read, and the table is cheaper
/// to read in full than through an index that holds most of it.
const fn all_listed(sort: Sort, by_folder: bool) -> &'static str {
    match (by_folder, sort) {
        (true, _) => "charts c INDEXED BY charts_browse WHERE c.mode = 0",
        (false, Sort::Title) => "charts c WHERE c.mode = 0",
        (false, _) => "charts c NOT INDEXED WHERE c.mode = 0",
    }
}

/// The listed charts a `LIKE` pattern finds, of [`candidates`]: grouped, by
/// `charts_browse` as in [`all_listed`], since the planner's `charts_title`
/// visits the same rows and then sorts them all.
const fn like_listed(by_folder: bool) -> &'static str {
    if by_folder {
        r"charts c INDEXED BY charts_browse WHERE c.norm_text LIKE ?1 ESCAPE '\' AND c.mode = 0"
    } else {
        r"charts c WHERE c.norm_text LIKE ?1 ESCAPE '\' AND c.mode = 0"
    }
}

/// The statement that chooses a search's rows: its limit, parameter `limit`,
/// counts only rows that match, and only listed ones match.
fn candidates(from: &str, order: &str, limit: usize) -> String {
    format!("SELECT c.id FROM {from} ORDER BY {order} LIMIT ?{limit}")
}

/// The charts `search` finds, in its order, at most its limit.
pub fn run(conn: &Connection, search: &Search<'_>) -> rusqlite::Result<Vec<ChartEntry>> {
    let limit = i64::try_from(search.limit).unwrap_or(i64::MAX);
    let filter = Filter::of(search.text);
    let (from, mut args): (&str, Vec<&dyn ToSql>) = match &filter {
        Filter::All => (all_listed(search.sort, search.by_folder), Vec::new()),
        Filter::Phrase { phrase, needle } => (
            "charts_fts JOIN charts c ON c.id = charts_fts.rowid
             WHERE charts_fts MATCH ?1 AND instr(c.norm_text, ?2) > 0 AND c.mode = 0",
            vec![phrase, needle],
        ),
        Filter::Like(pattern) => (like_listed(search.by_folder), vec![pattern]),
    };
    // The limit is the last parameter, in the candidates' query, so it
    // counts only rows that match.
    args.push(&limit);
    let order = order(search.sort, search.by_folder);
    let sql = format!(
        "SELECT {} FROM charts c WHERE c.id IN ({}) ORDER BY {order}",
        db::ENTRY_COLUMNS,
        candidates(from, &order, args.len()),
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query(args.as_slice())?;
    rows.mapped(db::entry).collect()
}

/// A folder of the library as it is stored: made only by
/// [`Library::top`](crate::Library::top) and
/// [`Library::level`](crate::Library::level), so no spelling from the settings
/// reaches a query.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FolderKey(String);

impl FolderKey {
    /// The folder.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        PathBuf::from(&self.0)
    }
}

/// A folder that is a level of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderRow {
    /// The folder.
    pub key: FolderKey,
    /// Its directory's name, or a root's whole path when it has none.
    pub name: String,
    /// The listed charts under it, at any depth.
    pub charts: u64,
}

/// What [`Library::level`](crate::Library::level) lists of a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Level {
    /// Its subfolders that are levels, by name.
    pub folders: Vec<FolderRow>,
    /// Its own charts and its song folders', in the order asked for.
    pub charts: Vec<ChartEntry>,
    /// Whether there were more rows than the limit.
    pub more: bool,
}

/// The stored folders under `key` are `lo < folder < hi`: the bytes of its
/// text, then exactly one separator, so a sibling sharing its text as a
/// prefix (`a b`, `a]`) is not among them, nor is a root that ends in its
/// separator (`D:\`), which is `lo` itself.
fn range(key: &str) -> (String, String) {
    let lo = if key.ends_with(MAIN_SEPARATOR) {
        key.to_owned()
    } else {
        format!("{key}{MAIN_SEPARATOR_STR}")
    };
    let mut hi = lo.clone();
    hi.pop();
    hi.push(char::from(MAIN_SEPARATOR as u8 + 1));
    (lo, hi)
}

/// `(folder, listed charts)` of every stored folder under `key`, in path order.
fn under(conn: &Connection, key: &str) -> rusqlite::Result<Vec<(String, u64)>> {
    let (lo, hi) = range(key);
    let mut stmt = conn.prepare(
        "SELECT folder, COUNT(*) FROM charts
         WHERE mode = 0 AND folder > ?1 AND folder < ?2 GROUP BY folder",
    )?;
    let rows = stmt.query_map([&lo, &hi], |r| {
        Ok((r.get(0)?, u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0)))
    })?;
    rows.collect()
}

/// The listed charts directly in `key`.
fn direct(conn: &Connection, key: &str) -> rusqlite::Result<u64> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM charts WHERE mode = 0 AND folder = ?1",
        [key],
        |r| r.get(0),
    )?;
    Ok(u64::try_from(n).unwrap_or(0))
}

/// See [`Library::top`](crate::Library::top).
pub fn top(conn: &Connection) -> rusqlite::Result<Vec<FolderRow>> {
    let mut stmt = conn.prepare("SELECT path FROM roots ORDER BY path")?;
    let roots: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut rows = Vec::new();
    for root in roots {
        let below: u64 = under(conn, &root)?.iter().map(|&(_, n)| n).sum();
        let charts = below + direct(conn, &root)?;
        if charts > 0 {
            let name = std::path::Path::new(&root)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&root)
                .to_owned();
            rows.push(FolderRow {
                key: FolderKey(root),
                name,
                charts,
            });
        }
    }
    Ok(rows)
}

/// The statement that reads a level's chart rows, in `sort` order: ?1 is the
/// array of folders that hold them, any number of them, and ?2 the limit. By
/// `charts_browse`, since left to itself the planner walks `charts_title` over
/// the whole library to avoid a sort of a few hundred rows.
fn level_charts(sort: Sort) -> String {
    format!(
        "SELECT {} FROM charts c INDEXED BY charts_browse
         WHERE c.mode = 0 AND c.folder IN rarray(?1)
         ORDER BY {} LIMIT ?2",
        db::ENTRY_COLUMNS,
        order(sort, false),
    )
}

/// See [`Library::level`](crate::Library::level). `between` runs between its
/// two reads, for the test that a commit there changes neither.
pub fn level(
    conn: &Connection,
    key: &FolderKey,
    sort: Sort,
    limit: usize,
    between: impl FnOnce(),
) -> rusqlite::Result<Level> {
    // A read transaction: one snapshot for both reads. Rolled back unused.
    let tx = conn.unchecked_transaction()?;
    let key_text = key.0.as_str();
    let (lo, _) = range(key_text);
    // Each direct subfolder: its own charts, those below it, by name.
    let mut children: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    let found = under(&tx, key_text)?;
    for (folder, n) in &found {
        let rest = folder.get(lo.len()..).unwrap_or_default();
        let (name, below) = rest
            .split_once(MAIN_SEPARATOR)
            .map_or((rest, false), |(name, _)| (name, true));
        let child = children.entry(name).or_default();
        if below {
            child.1 += n;
        } else {
            child.0 += n;
        }
    }
    let mut folders = Vec::new();
    // A song folder: charts of its own and nothing listed below it. It has no
    // row: its charts are this level's.
    let mut holding = vec![Value::Text(key_text.to_owned())];
    for (name, (own, below)) in children {
        if below == 0 {
            holding.push(Value::Text(format!("{lo}{name}")));
        } else {
            folders.push(FolderRow {
                key: FolderKey(format!("{lo}{name}")),
                name: name.to_owned(),
                charts: own + below,
            });
        }
    }
    between();
    let more_folders = folders.len() > limit;
    folders.truncate(limit);
    let left = limit - folders.len();
    let past_limit = i64::try_from(left)
        .unwrap_or(i64::MAX - 1)
        .saturating_add(1);
    let mut stmt = tx.prepare(&level_charts(sort))?;
    let rows = stmt.query(params![Rc::new(holding), past_limit])?;
    let mut charts: Vec<ChartEntry> = rows.mapped(db::entry).collect::<rusqlite::Result<_>>()?;
    let more_charts = charts.len() > left;
    charts.truncate(left);
    Ok(Level {
        folders,
        charts,
        more: more_folders || more_charts,
    })
}

pub fn listed_md5s(conn: &Connection) -> rusqlite::Result<HashMap<[u8; 16], u64>> {
    let mut stmt = conn.prepare("SELECT md5 FROM charts NOT INDEXED WHERE mode = 0")?;
    let mut rows = stmt.query([])?;
    let mut counts = HashMap::new();
    while let Some(row) = rows.next()? {
        *counts.entry(row.get::<_, [u8; 16]>(0)?).or_insert(0) += 1;
    }
    Ok(counts)
}

pub fn by_md5(
    conn: &Connection,
    md5s: &[[u8; 16]],
    sort: Sort,
    limit: usize,
) -> rusqlite::Result<Level> {
    let wanted: Vec<Value> = md5s.iter().map(|m| Value::Blob(m.to_vec())).collect();
    let past_limit = i64::try_from(limit)
        .unwrap_or(i64::MAX - 1)
        .saturating_add(1);
    let mut stmt = conn.prepare(&format!(
        "SELECT {} FROM charts c NOT INDEXED
         WHERE c.mode = 0 AND c.md5 IN rarray(?1)
         ORDER BY {} LIMIT ?2",
        db::ENTRY_COLUMNS,
        order(sort, false),
    ))?;
    let rows = stmt.query(params![Rc::new(wanted), past_limit])?;
    let mut charts: Vec<ChartEntry> = rows.mapped(db::entry).collect::<rusqlite::Result<_>>()?;
    let more = charts.len() > limit;
    charts.truncate(limit);
    Ok(Level {
        folders: Vec::new(),
        charts,
        more,
    })
}

/// See [`Library::unlisted`](crate::Library::unlisted).
pub fn unlisted(conn: &Connection) -> rusqlite::Result<u64> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM charts WHERE mode <> 0", [], |r| {
        r.get(0)
    })?;
    Ok(u64::try_from(n).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_folds_width_case_and_kana() {
        assert_eq!(normalize("ＡＢＣ"), "abc");
        assert_eq!(normalize("ｶﾞｷﾞ"), "がぎ");
        assert_eq!(normalize("カタカナ ヴ ヶ"), "かたかな ゔ ゖ");
        // Outside U+30A1-U+30F6: the long sound mark and U+30F7.
        assert_eq!(normalize("ーヷ"), "ーヷ");
        assert_eq!(normalize("Ⅻ"), "xii");
    }

    #[test]
    fn short_queries_escape_like_wildcards() {
        assert_eq!(Filter::of("%"), Filter::Like(r"%\%%".to_owned()));
        assert_eq!(Filter::of("a_"), Filter::Like(r"%a\_%".to_owned()));
        assert_eq!(Filter::of(r"\"), Filter::Like(r"%\\%".to_owned()));
    }

    #[test]
    fn long_queries_are_one_quoted_phrase() {
        assert_eq!(
            Filter::of(r#"say "hi""#),
            Filter::Phrase {
                phrase: r#""say ""hi""""#.to_owned(),
                needle: r#"say "hi""#.to_owned(),
            }
        );
        // Counted after normalization: one character of NFKC "ｶﾞ".
        assert_eq!(Filter::of("ｶﾞa"), Filter::Like("%がa%".to_owned()));
    }

    #[test]
    fn the_title_order_reads_its_index() {
        let conn = Connection::open_in_memory().unwrap();
        db::create(&conn).unwrap();
        let plan = |sql: &str| -> String {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let args = vec![200; stmt.parameter_count()];
            let rows = stmt
                .query_map(rusqlite::params_from_iter(args), |r| r.get::<_, String>(3))
                .unwrap();
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join("; ")
        };
        let of = |sort, by_folder| {
            plan(&candidates(
                all_listed(sort, by_folder),
                &order(sort, by_folder),
                1,
            ))
        };
        let title = of(Sort::Title, false);
        assert!(title.contains("charts_title"), "{title}");
        assert!(!title.contains("TEMP B-TREE"), "{title}");
        for sort in [Sort::Title, Sort::Artist, Sort::Level, Sort::Modified] {
            // Grouped: sorted within a folder, so the limit stops the walk.
            for from in [all_listed(sort, true), like_listed(true)] {
                let grouped = plan(&candidates(from, &order(sort, true), 2));
                assert!(grouped.contains("charts_browse (mode=?)"), "{grouped}");
                assert!(!grouped.contains("FOR ORDER BY"), "{grouped}");
            }
        }
        for sort in [Sort::Artist, Sort::Level, Sort::Modified] {
            let whole = of(sort, false);
            assert!(whole.starts_with("SCAN c;"), "{whole}");
        }
    }

    /// However many song folders a level has, its chart rows seek them by
    /// `charts_browse`, for every order.
    #[test]
    fn a_levels_charts_read_the_browse_index() {
        let conn = Connection::open_in_memory().unwrap();
        rusqlite::vtab::array::load_module(&conn).unwrap();
        db::create(&conn).unwrap();
        for sort in [Sort::Title, Sort::Artist, Sort::Level, Sort::Modified] {
            let sql = format!("EXPLAIN QUERY PLAN {}", level_charts(sort));
            let mut stmt = conn.prepare(&sql).unwrap();
            let rows = stmt
                .query_map(params![Rc::new(Vec::<Value>::new()), 1], |r| {
                    r.get::<_, String>(3)
                })
                .unwrap();
            let plan = rows
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join("; ");
            assert!(
                plan.contains("charts_browse (mode=? AND folder=?)"),
                "{sort:?}: {plan}"
            );
        }
    }

    /// A commit between a level's two reads changes neither: its song folder
    /// was found before it, and its charts are read at the same snapshot.
    #[test]
    fn a_levels_two_reads_see_one_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("songs");
        let song = root.join("shard").join("song");
        std::fs::create_dir_all(&song).unwrap();
        std::fs::write(song.join("a.bms"), "#TITLE a\n#00138:01\n").unwrap();
        let db_path = dir.path().join("library.db");
        let (lib, _) = crate::Library::open(&db_path).unwrap();
        lib.scan(std::slice::from_ref(&root), crate::ScanOptions::default())
            .unwrap()
            .finish()
            .unwrap();
        let shard = FolderKey(root.join("shard").to_str().unwrap().to_owned());
        let folder = song.to_str().unwrap().to_owned();
        let before = level(lib.reader(), &shard, Sort::Title, 10, || {}).unwrap();
        assert_eq!(before.charts.len(), 1);
        let during = level(lib.reader(), &shard, Sort::Title, 10, || {
            Connection::open(&db_path)
                .unwrap()
                .execute(
                    "INSERT INTO charts (root, path, size, mtime_ns, sha256, md5, title, norm_text,
                         folder, mode, random, bga, loader, difficulty_level)
                     SELECT id, 'new.bms', 0, 0, zeroblob(32), zeroblob(16), 'new', 'new', ?1,
                         0, 0, 0, 0, 0
                     FROM roots",
                    [&folder],
                )
                .unwrap();
        })
        .unwrap();
        assert_eq!(during, before);
        let after = level(lib.reader(), &shard, Sort::Title, 10, || {}).unwrap();
        assert_eq!(after.charts.len(), 2, "the commit itself went through");
    }

    #[test]
    fn a_range_ends_in_one_separator() {
        let (lo, hi) = range("root");
        assert_eq!(lo, format!("root{MAIN_SEPARATOR}"));
        assert!(lo < hi);
        let (rooted, _) = range(&format!("root{MAIN_SEPARATOR}"));
        assert_eq!(rooted, lo);
        assert!(format!("root{MAIN_SEPARATOR}child") < hi);
        assert!("root b" < lo.as_str(), "a sibling sorts before");
        assert!(format!("root{}", char::from(MAIN_SEPARATOR as u8 + 1)) >= hi);
    }

    #[test]
    fn control_characters_are_dropped() {
        assert_eq!(normalize("a\0b\u{1F}c\td\u{7F}"), "abcd\u{7F}");
        assert_eq!(Filter::of(""), Filter::All);
        assert_eq!(Filter::of("\0\n\u{1F}"), Filter::All);
        assert_eq!(Filter::of("a\0b"), Filter::Like("%ab%".to_owned()));
    }
}
