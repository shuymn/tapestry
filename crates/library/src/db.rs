//! The database file: its version, its schema, and the statements the scan and
//! the reader run.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bms_model::{ChartSummary, LnMode, Tempo, TimeUs};
use bms_parser::{ChartFacts, ChartMode, Header};
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, params};

use crate::search::Keys;
use crate::stored_profile::{self, MAX_PROFILE_BYTES, StoredProfile};
use crate::{ChartEntry, ChartInfoView, ChartNames, LibraryError, Name, SCHEMA_VERSION};

/// How long a connection waits for another one's lock, such as a checkpoint.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The `user_version` of the database at `path`, or `None` when there is no
/// file. Nothing else is read from it.
pub fn stored_version(path: &Path) -> rusqlite::Result<Option<i64>> {
    match fs::metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        _ => {}
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let version = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    conn.close().map_err(|(_, e)| e)?;
    Ok(Some(version))
}

/// The database file and its `-wal` and `-shm` files.
fn files(path: &Path) -> [PathBuf; 3] {
    let with = |suffix: &str| {
        let mut name = OsString::from(path.as_os_str());
        name.push(suffix);
        PathBuf::from(name)
    };
    [path.to_owned(), with("-wal"), with("-shm")]
}

/// Deletes the database file and its `-wal` and `-shm` files, those that
/// exist.
pub fn remove(path: &Path) -> Result<(), LibraryError> {
    for file in files(path) {
        match fs::remove_file(&file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                return Err(LibraryError::Remove {
                    path: file,
                    source: e,
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// A connection in WAL mode, creating the file when it is missing.
pub fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    // For a level's array of folders, which may pass the limit on parameters.
    rusqlite::vtab::array::load_module(&conn)?;
    let mode: String =
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(rusqlite::Error::InvalidParameterName(format!(
            "journal_mode {mode}, not WAL"
        )));
    }
    Ok(conn)
}

/// The bests tables of the current bests version ([`crate::BESTS_VERSION`]),
/// `scores` and `progress`: created with the schema, and dropped and created
/// again when the stored bests tuple is not this build's, so a change of
/// their columns needs no schema change. `play` is a [`crate::Breakdown`] in
/// its fixed layout ([`crate::bests::BREAKDOWN_BYTES`] bytes, the length its
/// check takes from the layout); the best's values are all set or all null.
/// `plays` and the `sum_*` columns add every counted normal play's count and
/// [`crate::Sums`], and the `practice_*` columns every practice round's
/// ([`crate::PlayKind`]). `progress` holds the judgments of the play
/// `play_sha256` names, one byte each ([`crate::bests::MAX_PROGRESS`] at
/// most), beside its key's breakdown; it keeps rowids, since a row can pass
/// a page.
pub(crate) fn bests_ddl() -> String {
    let len = crate::bests::BREAKDOWN_BYTES;
    let max = crate::bests::MAX_PROGRESS;
    format!(
        "CREATE TABLE scores (
             preset_sha256 BLOB NOT NULL,
             ln_mode INTEGER NOT NULL,
             chart_sha256 BLOB NOT NULL,
             plays INTEGER NOT NULL,
             clears INTEGER NOT NULL DEFAULT 0,
             best_ex INTEGER,
             best_bp INTEGER,
             best_combo INTEGER,
             cleared BLOB,
             combo_lamp INTEGER NOT NULL DEFAULT 0 CHECK (combo_lamp BETWEEN 0 AND 3),
             play_sha256 BLOB CHECK (play_sha256 IS NULL OR length(play_sha256) = 32),
             play BLOB CHECK (play IS NULL OR length(play) = {len}),
             sum_perfect INTEGER NOT NULL DEFAULT 0 CHECK (sum_perfect >= 0),
             sum_great INTEGER NOT NULL DEFAULT 0 CHECK (sum_great >= 0),
             sum_good INTEGER NOT NULL DEFAULT 0 CHECK (sum_good >= 0),
             sum_bad INTEGER NOT NULL DEFAULT 0 CHECK (sum_bad >= 0),
             sum_poor INTEGER NOT NULL DEFAULT 0 CHECK (sum_poor >= 0),
             sum_play_us INTEGER NOT NULL DEFAULT 0 CHECK (sum_play_us >= 0),
             practice_plays INTEGER NOT NULL DEFAULT 0 CHECK (practice_plays >= 0),
             practice_sum_perfect INTEGER NOT NULL DEFAULT 0 CHECK (practice_sum_perfect >= 0),
             practice_sum_great INTEGER NOT NULL DEFAULT 0 CHECK (practice_sum_great >= 0),
             practice_sum_good INTEGER NOT NULL DEFAULT 0 CHECK (practice_sum_good >= 0),
             practice_sum_bad INTEGER NOT NULL DEFAULT 0 CHECK (practice_sum_bad >= 0),
             practice_sum_poor INTEGER NOT NULL DEFAULT 0 CHECK (practice_sum_poor >= 0),
             practice_sum_play_us INTEGER NOT NULL DEFAULT 0 CHECK (practice_sum_play_us >= 0),
             CHECK ((best_ex IS NULL) = (best_bp IS NULL)
                 AND (best_ex IS NULL) = (best_combo IS NULL)
                 AND (best_ex IS NULL) = (play_sha256 IS NULL)
                 AND (best_ex IS NULL) = (play IS NULL)),
             PRIMARY KEY (preset_sha256, ln_mode, chart_sha256)
         ) WITHOUT ROWID;
         CREATE TABLE progress (
             preset_sha256 BLOB NOT NULL,
             ln_mode INTEGER NOT NULL,
             chart_sha256 BLOB NOT NULL,
             play_sha256 BLOB NOT NULL CHECK (length(play_sha256) = 32),
             judgments BLOB NOT NULL CHECK (length(judgments) <= {max}),
             PRIMARY KEY (preset_sha256, ln_mode, chart_sha256)
         );"
    )
}

/// Creates schema [`SCHEMA_VERSION`] in an empty database, version included,
/// in one transaction.
///
/// `charts_fts` is an external-content FTS5 index of `charts.norm_text`
/// kept by triggers: every statement that inserts, updates or deletes a
/// chart row, the scan's upserts and removals and the removal of a root's
/// rows alike, changes the index in its own transaction. The trigram
/// tokenizer is case-sensitive, since `norm_text` is already lowercased and
/// a second case folding of its own would make it disagree with `LIKE`;
/// diacritics are kept, as normalization keeps them.
pub fn create(conn: &Connection) -> rusqlite::Result<()> {
    let scores = bests_ddl();
    conn.execute_batch(&format!(
        "BEGIN;
         CREATE TABLE roots (
             id INTEGER PRIMARY KEY,
             path TEXT NOT NULL UNIQUE
         );
         CREATE TABLE charts (
             id INTEGER PRIMARY KEY,
             root INTEGER NOT NULL REFERENCES roots(id),
             path TEXT NOT NULL UNIQUE,
             size INTEGER NOT NULL,
             mtime_ns INTEGER NOT NULL,
             sha256 BLOB NOT NULL,
             md5 BLOB NOT NULL,
             title TEXT,
             subtitle TEXT,
             artist TEXT,
             subartist TEXT,
             genre TEXT,
             playlevel TEXT,
             level INTEGER,
             difficulty TEXT,
             bpm TEXT,
             norm_text TEXT NOT NULL,
             title_key TEXT,
             artist_key TEXT,
             folder TEXT NOT NULL,
             mode INTEGER NOT NULL,
             random INTEGER NOT NULL,
             ln_mode INTEGER,
             bga INTEGER NOT NULL,
             loader INTEGER NOT NULL,
             taps INTEGER,
             longs INTEGER,
             mines INTEGER,
             length_us INTEGER,
             last_note_end_us INTEGER,
             tempo_start BLOB,
             tempo_min BLOB,
             tempo_max BLOB,
             tempo_main BLOB,
             has_text INTEGER,
             has_stop INTEGER,
             rank_kind INTEGER,
             rank_value INTEGER,
             stagefile TEXT,
             banner TEXT,
             preview TEXT,
             image_names INTEGER,
             key_taps INTEGER,
             key_longs INTEGER,
             scratch_taps INTEGER,
             scratch_longs INTEGER,
             density_peak INTEGER,
             density_end INTEGER,
             density_end_x100 INTEGER,
             density_average INTEGER,
             density_average_x100 INTEGER,
             gauge_total INTEGER,
             main_bpm INTEGER,
             difficulty_level INTEGER NOT NULL
         );
         CREATE TABLE profiles (
             chart_id INTEGER PRIMARY KEY REFERENCES charts(id) ON DELETE CASCADE,
             sha256 BLOB NOT NULL CHECK (length(sha256) = 32),
             loader INTEGER NOT NULL,
             data BLOB NOT NULL CHECK (length(data) <= {MAX_PROFILE_BYTES})
         );
         CREATE INDEX charts_root ON charts(root);
         CREATE INDEX charts_title ON charts(mode, title_key IS NULL, title_key, path);
         CREATE INDEX charts_browse ON charts(mode, folder);
         CREATE VIRTUAL TABLE charts_fts USING fts5(
             norm_text,
             content = 'charts',
             content_rowid = 'id',
             tokenize = 'trigram case_sensitive 1'
         );
         CREATE TRIGGER charts_fts_insert AFTER INSERT ON charts BEGIN
             INSERT INTO charts_fts (rowid, norm_text) VALUES (new.id, new.norm_text);
         END;
         CREATE TRIGGER charts_fts_delete AFTER DELETE ON charts BEGIN
             INSERT INTO charts_fts (charts_fts, rowid, norm_text)
                 VALUES ('delete', old.id, old.norm_text);
         END;
         CREATE TRIGGER charts_fts_update AFTER UPDATE ON charts BEGIN
             INSERT INTO charts_fts (charts_fts, rowid, norm_text)
                 VALUES ('delete', old.id, old.norm_text);
             INSERT INTO charts_fts (rowid, norm_text) VALUES (new.id, new.norm_text);
         END;
         CREATE INDEX charts_sha ON charts(sha256, path);
         CREATE TABLE meta (
             id INTEGER PRIMARY KEY CHECK (id = 1),
             replay_format INTEGER NOT NULL,
             canonical INTEGER NOT NULL,
             evaluator INTEGER NOT NULL,
             loader INTEGER NOT NULL,
             bests INTEGER NOT NULL,
             requested INTEGER NOT NULL,
             completed INTEGER NOT NULL
         );
         {scores}
         CREATE TABLE counted (
             path TEXT NOT NULL,
             body_sha256 BLOB NOT NULL,
             size INTEGER NOT NULL,
             mtime_ns INTEGER NOT NULL,
             PRIMARY KEY (path, body_sha256)
         ) WITHOUT ROWID;
         CREATE TABLE refused (
             path TEXT NOT NULL PRIMARY KEY,
             size INTEGER NOT NULL,
             mtime_ns INTEGER NOT NULL,
             reason INTEGER NOT NULL,
             waits_for BLOB
         ) WITHOUT ROWID;
         CREATE TABLE loudness (
             chart_sha256 BLOB NOT NULL CHECK (length(chart_sha256) = 32),
             loader_version INTEGER NOT NULL,
             sounds BLOB NOT NULL CHECK (length(sounds) = 32),
             mixer_version INTEGER NOT NULL,
             analysis_version INTEGER NOT NULL,
             rate INTEGER NOT NULL,
             integrated REAL,
             true_peak REAL NOT NULL,
             over_range INTEGER NOT NULL,
             PRIMARY KEY (chart_sha256, loader_version, sounds, mixer_version,
                          analysis_version, rate)
         ) WITHOUT ROWID;
         PRAGMA user_version = {SCHEMA_VERSION};
         COMMIT;"
    ))
}

/// The versions bests are derived under (design.md "Personal Bests"): a
/// difference in any of them makes every stored best stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tuple {
    /// The replay format version.
    pub replay_format: i64,
    /// The canonical preset encoding's version.
    pub canonical: i64,
    /// The standard evaluator's version.
    pub evaluator: i64,
    /// The chart loader's version.
    pub loader: i64,
    /// The bests rules' version, [`BESTS_VERSION`](crate::BESTS_VERSION).
    pub bests: i64,
}

impl fmt::Display for Tuple {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "replay format {}, canonical encoding {}, evaluator {}, loader {}, bests {}",
            self.replay_format, self.canonical, self.evaluator, self.loader, self.bests
        )
    }
}

impl Tuple {
    /// This build's.
    #[must_use]
    pub fn current() -> Self {
        Self {
            replay_format: i64::from(replay::FORMAT_VERSION),
            canonical: i64::try_from(rules::CANONICAL_VERSION).unwrap_or(i64::MAX),
            evaluator: i64::from(rules::Implementation::STANDARD_VERSION),
            loader: i64::from(bms_parser::LOADER_VERSION),
            bests: crate::BESTS_VERSION,
        }
    }
}

/// The stored tuple, `None` without a `meta` row.
pub fn stored_tuple(conn: &Connection) -> rusqlite::Result<Option<Tuple>> {
    conn.query_row(
        "SELECT replay_format, canonical, evaluator, loader, bests FROM meta WHERE id = 1",
        [],
        |r| {
            Ok(Tuple {
                replay_format: r.get(0)?,
                canonical: r.get(1)?,
                evaluator: r.get(2)?,
                loader: r.get(3)?,
                bests: r.get(4)?,
            })
        },
    )
    .optional()
}

/// Makes the stored bests this build's: when the tuple differs or is
/// missing, creates `scores` again in this build's layout, clears `counted`
/// and `refused`, writes the tuple and requests a catch-up, in one
/// transaction; no stored best is read. Returns the tuple found when it was
/// not this build's.
pub fn check_tuple(conn: &mut Connection) -> rusqlite::Result<Option<Option<Tuple>>> {
    let tx = conn.transaction()?;
    let stored = stored_tuple(&tx)?;
    let current = Tuple::current();
    if stored == Some(current) {
        return Ok(None);
    }
    // The derived tables of another interpretation are discarded unread;
    // the bests tables are created again in this version's layout.
    tx.execute_batch(&format!(
        "DROP TABLE IF EXISTS scores; DROP TABLE IF EXISTS progress; {} DELETE FROM counted;
         DELETE FROM refused;",
        bests_ddl()
    ))?;
    tx.execute(
        "INSERT INTO meta (id, replay_format, canonical, evaluator, loader, bests, requested,
             completed)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, 1, 0)
         ON CONFLICT (id) DO UPDATE SET replay_format = excluded.replay_format,
             canonical = excluded.canonical, evaluator = excluded.evaluator,
             loader = excluded.loader, bests = excluded.bests,
             requested = requested + 1",
        params![
            current.replay_format,
            current.canonical,
            current.evaluator,
            current.loader,
            current.bests
        ],
    )?;
    tx.commit()?;
    Ok(Some(stored))
}

/// Requests a catch-up: `requested` rises by one, durably.
pub fn request(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("UPDATE meta SET requested = requested + 1 WHERE id = 1", [])
        .map(|_| ())
}

/// `(requested, completed)`.
pub fn progress(conn: &Connection) -> rusqlite::Result<(i64, i64)> {
    conn.query_row(
        "SELECT requested, completed FROM meta WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

/// A chart file as a parser read it.
#[derive(Debug)]
pub struct Row {
    pub root: i64,
    pub path: String,
    pub size: i64,
    pub mtime_ns: i64,
    pub sha256: [u8; 32],
    pub md5: [u8; 16],
    pub header: Header,
    pub mode: ChartMode,
    pub random: bool,
    /// [`ChartEntry::ln_mode`].
    pub ln_mode: Option<LnMode>,
    pub bga: bool,
    pub summary: Option<ChartSummary>,
    /// [`ChartEntry::tempo_main`].
    pub tempo_main: Option<Tempo>,
    /// [`ChartEntry::facts`].
    pub facts: Option<ChartFacts>,
    /// [`ChartEntry::rank`].
    pub rank: Option<Option<rules::JudgeRank>>,
    /// [`ChartEntry::images`].
    pub images: Option<ChartNames>,
    /// [`ChartEntry::info`].
    pub info: Option<ChartInfoView>,
    /// The seed-0 branch's profile in its stored form
    /// ([`stored_profile::encode`]); none when the branch is refused.
    pub profile: Option<Vec<u8>>,
}

/// A rank as `charts.rank_kind` and `rank_value` store it: no kind when the
/// seed-0 branch is refused; kind 0 with no rank header (its value 0,
/// unread); kind 1 a `#RANK`, as written; kind 2 a `#DEFEXRANK`, in
/// thousandths.
fn rank_columns(rank: Option<Option<rules::JudgeRank>>) -> (Option<i64>, Option<i64>) {
    match rank {
        None => (None, None),
        Some(None) => (Some(0), Some(0)),
        Some(Some(rules::JudgeRank::Rank(r))) => (Some(1), Some(i64::from(r))),
        Some(Some(rules::JudgeRank::DefExRankMilli(m))) => (Some(2), Some(m)),
    }
}

/// `image_names`' bit of an overlong stage file.
const OVERLONG_STAGEFILE: i64 = 1;
/// `image_names`' bit of an overlong banner.
const OVERLONG_BANNER: i64 = 2;
const OVERLONG_PREVIEW: i64 = 4;

/// Image names as `charts.stagefile`, `banner` and `image_names` store
/// them: no mask when the seed-0 branch is refused; a name only when it is
/// [`Name::Named`], an overlong one by its bit, never its text.
fn image_columns(images: Option<&ChartNames>) -> ImageColumns<'_> {
    let Some(images) = images else {
        return ImageColumns::default();
    };
    fn column(name: &Name, bit: i64) -> (Option<&str>, i64) {
        match name {
            Name::None => (None, 0),
            Name::Named(text) => (Some(text.as_str()), 0),
            Name::Overlong => (None, bit),
        }
    }
    let (stagefile, a) = column(&images.stagefile, OVERLONG_STAGEFILE);
    let (banner, b) = column(&images.banner, OVERLONG_BANNER);
    let (preview, c) = column(&images.preview, OVERLONG_PREVIEW);
    ImageColumns {
        stagefile,
        banner,
        preview,
        mask: Some(a | b | c),
    }
}

#[derive(Default)]
struct ImageColumns<'a> {
    stagefile: Option<&'a str>,
    banner: Option<&'a str>,
    preview: Option<&'a str>,
    mask: Option<i64>,
}

/// The names of [`image_columns`].
fn images_of(
    stagefile: Option<String>,
    banner: Option<String>,
    preview: Option<String>,
    mask: Option<i64>,
) -> Option<ChartNames> {
    let mask = mask?;
    let name = |text: Option<String>, bit: i64| {
        if mask & bit != 0 {
            Name::Overlong
        } else {
            text.map_or(Name::None, Name::Named)
        }
    };
    Some(ChartNames {
        stagefile: name(stagefile, OVERLONG_STAGEFILE),
        banner: name(banner, OVERLONG_BANNER),
        preview: name(preview, OVERLONG_PREVIEW),
    })
}

/// The rank of [`rank_columns`]; none for an unknown kind, or a rank kind
/// without its value, which no row this build wrote holds.
fn rank_of(kind: Option<i64>, value: Option<i64>) -> Option<Option<rules::JudgeRank>> {
    match (kind?, value) {
        (0, _) => Some(None),
        (1, Some(v)) => i32::try_from(v)
            .ok()
            .map(|r| Some(rules::JudgeRank::Rank(r))),
        (2, Some(v)) => Some(Some(rules::JudgeRank::DefExRankMilli(v))),
        _ => None,
    }
}

/// A mode as `charts.mode` stores it; the lists read 0 alone.
const fn mode_value(mode: ChartMode) -> i64 {
    match mode {
        ChartMode::SevenKey => 0,
        ChartMode::FiveKey => 1,
        ChartMode::TwoPlayer => 2,
    }
}

/// What a scan starts from.
#[derive(Debug, Default)]
pub struct Prepared {
    /// The roots to walk, with their ids, in the order given.
    pub roots: Vec<(i64, PathBuf)>,
    /// The `(size, mtime_ns)` of every indexed chart under those roots.
    pub known: HashMap<String, (i64, i64)>,
    /// Rows removed because their root is no longer configured.
    pub removed: u64,
}

/// Makes `roots` the table's roots, removing the charts of any other root,
/// and reads what is indexed under them. A root whose path is not Unicode
/// cannot be stored and is left out.
pub fn prepare(conn: &mut Connection, roots: &[PathBuf]) -> rusqlite::Result<Prepared> {
    let tx = conn.transaction()?;
    let mut prepared = Prepared::default();
    for root in roots {
        let Some(text) = root.to_str() else {
            continue;
        };
        tx.execute("INSERT OR IGNORE INTO roots (path) VALUES (?1)", [text])?;
        let id: i64 = tx.query_row("SELECT id FROM roots WHERE path = ?1", [text], |r| r.get(0))?;
        if prepared.roots.iter().all(|&(other, _)| other != id) {
            prepared.roots.push((id, root.clone()));
        }
    }
    let stale: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT id FROM roots")?;
        let ids = stmt.query_map([], |r| r.get(0))?;
        ids.collect::<rusqlite::Result<Vec<i64>>>()?
            .into_iter()
            .filter(|id| prepared.roots.iter().all(|&(kept, _)| kept != *id))
            .collect()
    };
    for id in stale {
        let removed = tx.execute("DELETE FROM charts WHERE root = ?1", [id])?;
        prepared.removed += u64::try_from(removed).unwrap_or(u64::MAX);
        tx.execute("DELETE FROM roots WHERE id = ?1", [id])?;
    }
    {
        // A row another loader version wrote matches no file's stamp, so it
        // is read again: its summary is that version's.
        let mut stmt = tx.prepare(
            "SELECT path, CASE WHEN loader = ?1 THEN size ELSE -1 END, mtime_ns FROM charts",
        )?;
        let rows = stmt.query_map([i64::from(bms_parser::LOADER_VERSION)], |r| {
            Ok((r.get(0)?, (r.get(1)?, r.get(2)?)))
        })?;
        for row in rows {
            let (path, stamp) = row?;
            prepared.known.insert(path, stamp);
        }
    }
    tx.commit()?;
    Ok(prepared)
}

/// Writes `upserts` and deletes the charts at `removals` in one
/// transaction. Returns how many rows the deletions removed.
///
/// Each upsert writes its chart's profile row too, stamped with the file's
/// SHA-256 and the loader version, or deletes it when the row has none (a
/// refused seed-0 branch), so a chart row never keeps another file's
/// profile; a removed chart's profile goes with it (`ON DELETE CASCADE`).
pub fn commit(
    conn: &mut Connection,
    upserts: &[Row],
    removals: &[String],
) -> rusqlite::Result<u64> {
    let tx = conn.transaction()?;
    let mut removed = 0_u64;
    {
        let mut upsert = tx.prepare(
            "INSERT INTO charts (root, path, size, mtime_ns, sha256, md5, title, subtitle,
                 artist, subartist, genre, playlevel, difficulty, bpm, norm_text, title_key,
                 artist_key, folder, mode, random, bga, loader, taps, longs, mines,
                 length_us, tempo_start, tempo_min, tempo_max, rank_kind, rank_value,
                 stagefile, banner, image_names, key_taps, key_longs, scratch_taps,
                 scratch_longs, density_peak, density_end, density_end_x100, density_average,
                 density_average_x100, gauge_total, main_bpm, level, difficulty_level,
                 last_note_end_us, tempo_main, has_text, has_stop, preview, ln_mode)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32,
                 ?33, ?34, ?35, ?36, ?37, ?38, ?39, ?40, ?41, ?42, ?43, ?44, ?45, ?46, ?47, ?48,
                 ?49, ?50, ?51, ?52, ?53)
             ON CONFLICT (path) DO UPDATE SET root = excluded.root, size = excluded.size,
                 mtime_ns = excluded.mtime_ns, sha256 = excluded.sha256, md5 = excluded.md5,
                 title = excluded.title, subtitle = excluded.subtitle,
                 artist = excluded.artist, subartist = excluded.subartist,
                 genre = excluded.genre, playlevel = excluded.playlevel,
                 difficulty = excluded.difficulty, bpm = excluded.bpm,
                 norm_text = excluded.norm_text, title_key = excluded.title_key,
                 artist_key = excluded.artist_key, mode = excluded.mode,
                 random = excluded.random, bga = excluded.bga, loader = excluded.loader,
                 taps = excluded.taps,
                 longs = excluded.longs, mines = excluded.mines,
                 length_us = excluded.length_us, tempo_start = excluded.tempo_start,
                 tempo_min = excluded.tempo_min, tempo_max = excluded.tempo_max,
                 rank_kind = excluded.rank_kind, rank_value = excluded.rank_value,
                 stagefile = excluded.stagefile, banner = excluded.banner,
                 image_names = excluded.image_names, key_taps = excluded.key_taps,
                 key_longs = excluded.key_longs, scratch_taps = excluded.scratch_taps,
                 scratch_longs = excluded.scratch_longs,
                 density_peak = excluded.density_peak, density_end = excluded.density_end,
                 density_end_x100 = excluded.density_end_x100,
                 density_average = excluded.density_average,
                 density_average_x100 = excluded.density_average_x100,
                 gauge_total = excluded.gauge_total, main_bpm = excluded.main_bpm,
                 level = excluded.level, difficulty_level = excluded.difficulty_level,
                 last_note_end_us = excluded.last_note_end_us,
                 tempo_main = excluded.tempo_main, has_text = excluded.has_text,
                 has_stop = excluded.has_stop, preview = excluded.preview,
                 ln_mode = excluded.ln_mode
             RETURNING id",
        )?;
        let mut put_profile = tx.prepare(
            "INSERT INTO profiles (chart_id, sha256, loader, data) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (chart_id) DO UPDATE SET sha256 = excluded.sha256,
                 loader = excluded.loader, data = excluded.data",
        )?;
        let mut drop_profile = tx.prepare("DELETE FROM profiles WHERE chart_id = ?1")?;
        for row in upserts {
            let h = &row.header;
            let keys = Keys::of(h);
            let summary = row.summary.as_ref();
            let (rank_kind, rank_value) = rank_columns(row.rank);
            let names = image_columns(row.images.as_ref());
            let info = row.info.as_ref();
            let id: i64 = upsert.query_row(
                params![
                    row.root,
                    row.path,
                    row.size,
                    row.mtime_ns,
                    row.sha256,
                    row.md5,
                    h.title,
                    h.subtitle,
                    h.artist,
                    h.subartist,
                    h.genre,
                    h.playlevel,
                    h.difficulty,
                    h.bpm,
                    keys.text,
                    keys.title,
                    keys.artist,
                    Path::new(&row.path)
                        .parent()
                        .and_then(Path::to_str)
                        .unwrap_or_default(),
                    mode_value(row.mode),
                    row.random,
                    row.bga,
                    i64::from(bms_parser::LOADER_VERSION),
                    summary.map(|s| s.taps),
                    summary.map(|s| s.longs),
                    summary.map(|s| s.mines),
                    summary.map(|s| s.length.0),
                    summary.map(|s| tempo_bytes(s.tempo_start)),
                    summary.map(|s| tempo_bytes(s.tempo_min)),
                    summary.map(|s| tempo_bytes(s.tempo_max)),
                    rank_kind,
                    rank_value,
                    names.stagefile,
                    names.banner,
                    names.mask,
                    info.map(|i| i.key_taps),
                    info.map(|i| i.key_longs),
                    info.map(|i| i.scratch_taps),
                    info.map(|i| i.scratch_longs),
                    info.map(|i| i.density_peak),
                    info.map(|i| i.density_end),
                    info.map(|i| i.density_end_hundredths),
                    info.map(|i| i.density_average),
                    info.map(|i| i.density_average_hundredths),
                    info.map(|i| i.total),
                    info.and_then(|i| i.main_bpm),
                    h.playlevel.as_deref().and_then(bms_parser::header_integer),
                    crate::difficulty::of(h, summary),
                    summary.map(|s| s.last_note_end.0),
                    row.tempo_main.map(tempo_bytes),
                    row.facts.map(|f| f.text),
                    row.facts.map(|f| f.stop),
                    names.preview,
                    row.ln_mode.map(ln_mode_value),
                ],
                |r| r.get(0),
            )?;
            match &row.profile {
                Some(data) => {
                    put_profile.execute(params![
                        id,
                        row.sha256,
                        i64::from(bms_parser::LOADER_VERSION),
                        data
                    ])?;
                }
                None => {
                    drop_profile.execute([id])?;
                }
            }
        }
        let mut delete = tx.prepare("DELETE FROM charts WHERE path = ?1")?;
        for path in removals {
            removed += u64::try_from(delete.execute([path])?).unwrap_or(u64::MAX);
        }
    }
    tx.commit()?;
    Ok(removed)
}

/// The columns [`entry`] reads, of `charts` as `c`.
pub const ENTRY_COLUMNS: &str = "c.path, c.size, c.mtime_ns, c.sha256, c.md5, c.title, \
     c.subtitle, c.artist, c.subartist, c.genre, c.playlevel, c.difficulty, c.bpm, c.random, \
     c.bga, c.taps, c.longs, c.mines, c.length_us, c.tempo_start, c.tempo_min, c.tempo_max, \
     c.rank_kind, c.rank_value, c.stagefile, c.banner, c.image_names, c.key_taps, c.key_longs, \
     c.scratch_taps, c.scratch_longs, c.density_peak, c.density_end, c.density_end_x100, \
     c.density_average, c.density_average_x100, c.gauge_total, c.main_bpm, c.difficulty_level, \
     c.last_note_end_us, c.tempo_main, c.has_text, c.has_stop, c.preview, c.ln_mode";

/// A tempo as a summary column stores it: `u128` does not fit an integer.
const fn tempo_bytes(tempo: Tempo) -> [u8; 16] {
    tempo.units().to_be_bytes()
}

/// The tempo in column `i` of `r`; none when it is `NULL` or out of range.
fn tempo_at(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Option<Tempo>> {
    let bytes: Option<[u8; 16]> = r.get(i)?;
    Ok(bytes.and_then(|b| Tempo::from_units(u128::from_be_bytes(b))))
}

/// The summary in the columns from `first` of [`ENTRY_COLUMNS`], its last
/// note's end at `last_note_end`; none when any is missing or a tempo is out
/// of range, which no row this build wrote holds.
fn summary(
    r: &rusqlite::Row<'_>,
    first: usize,
    last_note_end: usize,
) -> rusqlite::Result<Option<ChartSummary>> {
    let tempo = |i: usize| tempo_at(r, first + i);
    let counts: (Option<u32>, Option<u32>, Option<u32>) =
        (r.get(first)?, r.get(first + 1)?, r.get(first + 2)?);
    let ends: (Option<i64>, Option<i64>) = (r.get(first + 3)?, r.get(last_note_end)?);
    let ((Some(taps), Some(longs), Some(mines)), (Some(length), Some(last_note_end))) =
        (counts, ends)
    else {
        return Ok(None);
    };
    let (Some(tempo_start), Some(tempo_min), Some(tempo_max)) = (tempo(4)?, tempo(5)?, tempo(6)?)
    else {
        return Ok(None);
    };
    Ok(Some(ChartSummary {
        taps,
        longs,
        mines,
        length: TimeUs(length),
        last_note_end: TimeUs(last_note_end),
        tempo_start,
        tempo_min,
        tempo_max,
    }))
}

/// The info in the columns from `first` of [`ENTRY_COLUMNS`]; none when any
/// but MAIN is missing, which only a refused branch's row holds.
fn info(r: &rusqlite::Row<'_>, first: usize) -> rusqlite::Result<Option<ChartInfoView>> {
    let mut values = [0_i32; 10];
    for (i, v) in values.iter_mut().enumerate() {
        match r.get::<_, Option<i32>>(first + i)? {
            Some(x) => *v = x,
            None => return Ok(None),
        }
    }
    let [
        key_taps,
        key_longs,
        scratch_taps,
        scratch_longs,
        density_peak,
        density_end,
        density_end_hundredths,
        density_average,
        density_average_hundredths,
        total,
    ] = values;
    Ok(Some(ChartInfoView {
        key_taps,
        key_longs,
        scratch_taps,
        scratch_longs,
        density_peak,
        density_end,
        density_end_hundredths,
        density_average,
        density_average_hundredths,
        total,
        main_bpm: r.get(first + 10)?,
    }))
}

/// The facts `charts.has_text` and `has_stop` store; none when either is
/// `NULL`, as for a refused seed-0 branch.
fn facts_of(text: Option<bool>, stop: Option<bool>) -> Option<ChartFacts> {
    Some(ChartFacts {
        text: text?,
        stop: stop?,
    })
}

/// A chart from a row of [`ENTRY_COLUMNS`].
pub fn entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<ChartEntry> {
    let size: i64 = r.get(1)?;
    Ok(ChartEntry {
        path: PathBuf::from(r.get::<_, String>(0)?),
        size: u64::try_from(size).unwrap_or(0),
        mtime_ns: r.get(2)?,
        sha256: r.get(3)?,
        md5: r.get(4)?,
        header: Header {
            title: r.get(5)?,
            subtitle: r.get(6)?,
            artist: r.get(7)?,
            subartist: r.get(8)?,
            genre: r.get(9)?,
            playlevel: r.get(10)?,
            difficulty: r.get(11)?,
            bpm: r.get(12)?,
        },
        random: r.get(13)?,
        bga: r.get(14)?,
        summary: summary(r, 15, 39)?,
        tempo_main: tempo_at(r, 40)?,
        facts: facts_of(r.get(41)?, r.get(42)?),
        rank: rank_of(r.get(22)?, r.get(23)?),
        images: images_of(r.get(24)?, r.get(25)?, r.get(43)?, r.get(26)?),
        info: info(r, 27)?,
        difficulty: r.get(38)?,
        ln_mode: r.get::<_, Option<i64>>(44)?.and_then(ln_mode_of),
    })
}

/// An LN mode as the `ln_mode` columns store it: 0 LN, 1 CN, 2 HCN.
#[must_use]
pub const fn ln_mode_value(mode: LnMode) -> i64 {
    match mode {
        LnMode::Ln => 0,
        LnMode::Cn => 1,
        LnMode::Hcn => 2,
    }
}

/// The LN mode a stored `ln_mode` value names; none for another value.
#[must_use]
pub const fn ln_mode_of(value: i64) -> Option<LnMode> {
    match value {
        0 => Some(LnMode::Ln),
        1 => Some(LnMode::Cn),
        2 => Some(LnMode::Hcn),
        _ => None,
    }
}

/// The stored profile of the chart at `path`, if its row is this file's
/// (`sha256`) by this build's loader and decodes within the bounds; none
/// otherwise, which the song list shows as no graphs.
pub fn profile(
    conn: &Connection,
    path: &str,
    sha256: &[u8; 32],
) -> rusqlite::Result<Option<StoredProfile>> {
    let row: Option<([u8; 32], i64, Vec<u8>)> = conn
        .query_row(
            "SELECT p.sha256, p.loader, p.data FROM profiles p
             JOIN charts c ON c.id = p.chart_id WHERE c.path = ?1",
            [path],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(row.and_then(|(stamp, loader, data)| {
        let current = loader == i64::from(bms_parser::LOADER_VERSION) && stamp == *sha256;
        current.then(|| stored_profile::decode(&data)).flatten()
    }))
}

/// Every indexed chart, by path.
pub fn charts(conn: &Connection) -> rusqlite::Result<Vec<ChartEntry>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {ENTRY_COLUMNS} FROM charts c ORDER BY c.path"
    ))?;
    let rows = stmt.query_map([], entry)?;
    rows.collect()
}
