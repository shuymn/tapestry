//! Scanning self-made chart files in a temporary folder into the library
//! database, and reopening it.

use std::fs::{self, File};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use library::{
    ChartNames, HEADER_FIELD_BYTES, IMAGE_NAME_BYTES, Library, Name, Opened, SCHEMA_VERSION,
    ScanOptions, ScanReport,
};
use tempfile::TempDir;

/// A summary comes with its row: it follows the file, to none when the loader
/// refuses seed 0's branch, and stays listed then, though another seed loads.
#[test]
fn the_scan_writes_each_charts_summary() {
    let fx = Fixture::new();
    let path = fx.root.join("a.bms");
    let write = |text: &str| fs::write(&path, text).unwrap();
    let summary = |lib: &Library| lib.charts().unwrap()[0].summary;
    write("#BPM 120\n#00111:0101\n#00138:01\n");
    let (lib, _) = fx.open();
    scan(&lib, std::slice::from_ref(&fx.root));
    let first = summary(&lib).unwrap();
    assert_eq!((first.taps, first.longs, first.mines), (2, 0, 0));
    assert!(!lib.charts().unwrap()[0].random);
    // Another file, of another size.
    write("#BPM 120\n#00111:010101\n#00138:01\n");
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(summary(&lib).unwrap().taps, 3);
    // Seed 0 draws 2 from `#RANDOM 2`, whose branch the loader refuses.
    let branch = "#BPM 120\n#00111:01\n#00138:01\n#RANDOM 2\n#IF 2\n#LNTYPE 2\n#ENDIF\n";
    write(branch);
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(summary(&lib), None, "the stored summary goes too");
    assert!(lib.charts().unwrap()[0].random);
    let dir = tempfile::tempdir().unwrap();
    let load = |seed| {
        let opts = bms_parser::LoadOptions {
            seed,
            ..bms_parser::LoadOptions::default()
        };
        bms_parser::load_bms(branch.as_bytes(), dir.path(), &opts)
    };
    assert!(load(0).is_err());
    assert!((1..16).any(|seed| load(seed).is_ok()), "another seed loads");
    let listed = lib
        .search(&library::Search {
            text: "",
            sort: library::Sort::Title,
            by_folder: false,
            limit: 10,
        })
        .unwrap();
    assert_eq!(listed.len(), 1, "listed and selectable");
}

fn chart_text(title: &str) -> String {
    format!("#PLAYER 1\n#TITLE {title}\n#ARTIST Maker\n#BPM 150\n#PLAYLEVEL 7\n#00111:0101\n")
}

fn scan(lib: &Library, roots: &[PathBuf]) -> ScanReport {
    lib.scan(roots, ScanOptions::default())
        .unwrap()
        .finish()
        .unwrap()
}

fn titles(lib: &Library) -> Vec<(PathBuf, String)> {
    lib.charts()
        .unwrap()
        .into_iter()
        .map(|c| (c.path, c.header.title.unwrap_or_default()))
        .collect()
}

/// Each chart's path and BGA flag, in path order.
fn bga_flags(lib: &Library) -> Vec<(PathBuf, bool)> {
    lib.charts()
        .unwrap()
        .into_iter()
        .map(|c| (c.path, c.bga))
        .collect()
}

struct Fixture {
    dir: TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("library")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        let root = dir.path().join("songs");
        fs::create_dir_all(&root).unwrap();
        Self { dir, root }
    }

    fn db(&self) -> PathBuf {
        self.dir.path().join("library.db")
    }

    fn open(&self) -> (Library, Opened) {
        Library::open(&self.db()).unwrap()
    }

    fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }
}

#[test]
fn scan_reads_headers_of_new_files() {
    let fx = Fixture::new();
    let (title, _, _) = encoding_rs::SHIFT_JIS.encode("曲名テスト");
    let mut sjis = b"#PLAYER 1\n#TITLE ".to_vec();
    sjis.extend_from_slice(&title);
    sjis.extend_from_slice(b"\n#GENRE Test\n");
    let a = fx.write("pack/a.bms", chart_text("Alpha").as_bytes());
    let b = fx.write("pack/deeper/b.BME", &sjis);
    let c = fx.write("c.bml", chart_text("Gamma").as_bytes());
    fx.write("pack/readme.txt", b"#TITLE not a chart");
    fx.write("pack/song.wav", b"RIFF");

    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Created);
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(
        report,
        ScanReport {
            found: 3,
            read: 3,
            ..ScanReport::default()
        }
    );
    let mut expected = vec![
        (a.clone(), "Alpha".to_owned()),
        (b, "曲名テスト".to_owned()),
        (c, "Gamma".to_owned()),
    ];
    expected.sort();
    assert_eq!(titles(&lib), expected);

    let entry = lib
        .charts()
        .unwrap()
        .into_iter()
        .find(|e| e.path == a)
        .unwrap();
    let bytes = fs::read(&a).unwrap();
    let identity = bms_parser::load_bms(&bytes, &fx.root, &bms_parser::LoadOptions::default())
        .unwrap()
        .chart
        .identity;
    assert_eq!(entry.sha256, identity.sha256, "the loader's file hash");
    assert_eq!(entry.md5, identity.md5);
    assert_eq!(entry.size, u64::try_from(bytes.len()).unwrap());
    assert_eq!(entry.header.artist.as_deref(), Some("Maker"));
    assert_eq!(entry.header.bpm.as_deref(), Some("150"));
    assert_eq!(entry.header.playlevel.as_deref(), Some("7"));
    assert_eq!(entry.header.genre, None);
}

#[test]
fn rescan_reads_only_changed_files() {
    let fx = Fixture::new();
    let kept = fx.write("kept.bms", chart_text("Kept").as_bytes());
    let resized = fx.write("resized.bms", chart_text("Old").as_bytes());
    let touched = fx.write("touched.bms", chart_text("Same size").as_bytes());
    let (lib, _) = fx.open();
    assert_eq!(scan(&lib, std::slice::from_ref(&fx.root)).read, 3);

    // A new size, and a new time at the same size.
    fs::write(&resized, chart_text("New and longer")).unwrap();
    fs::write(&touched, chart_text("Edit size")).unwrap();
    let later = SystemTime::now() + Duration::from_secs(60);
    File::options()
        .write(true)
        .open(&touched)
        .unwrap()
        .set_modified(later)
        .unwrap();

    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(
        report,
        ScanReport {
            found: 3,
            unchanged: 1,
            read: 2,
            ..ScanReport::default()
        }
    );
    let mut expected = vec![
        (kept, "Kept".to_owned()),
        (resized, "New and longer".to_owned()),
        (touched, "Edit size".to_owned()),
    ];
    expected.sort();
    assert_eq!(titles(&lib), expected);

    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.unchanged, report.read), (3, 3, 0));
}

#[test]
fn deleted_files_leave_the_index() {
    let fx = Fixture::new();
    let kept = fx.write("a/kept.bms", chart_text("Kept").as_bytes());
    let gone = fx.write("a/gone.bms", chart_text("Gone").as_bytes());
    fx.write("b/folder.bms", chart_text("Folder").as_bytes());
    let (lib, _) = fx.open();
    assert_eq!(scan(&lib, std::slice::from_ref(&fx.root)).read, 3);

    fs::remove_file(&gone).unwrap();
    fs::remove_dir_all(fx.root.join("b")).unwrap();
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(
        report,
        ScanReport {
            found: 1,
            unchanged: 1,
            removed: 2,
            ..ScanReport::default()
        }
    );
    assert_eq!(titles(&lib), vec![(kept, "Kept".to_owned())]);
}

#[test]
fn removed_root_leaves_the_index_and_missing_root_stays() {
    let fx = Fixture::new();
    let other = fx.dir.path().join("other");
    fs::create_dir_all(&other).unwrap();
    let in_other = other.join("x.bms");
    fs::write(&in_other, chart_text("Other")).unwrap();
    let in_root = fx.write("y.bms", chart_text("Root").as_bytes());
    let (lib, _) = fx.open();
    let roots = [fx.root.clone(), other.clone()];
    assert_eq!(scan(&lib, &roots).read, 2);

    // A configured root that cannot be listed, as an unplugged drive,
    // keeps its rows.
    let away = fx.dir.path().join("away");
    fs::rename(&other, &away).unwrap();
    let report = scan(&lib, &roots);
    assert_eq!((report.found, report.removed), (1, 0));
    assert_eq!(titles(&lib).len(), 2);

    // A root no longer configured loses its rows.
    fs::rename(&away, &other).unwrap();
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.removed), (1, 1));
    assert_eq!(titles(&lib), vec![(in_root, "Root".to_owned())]);
}

#[test]
fn long_header_values_are_cut_at_a_character_boundary() {
    let fx = Fixture::new();
    // 3 bytes per character, so the cap falls inside one.
    let title = "あ".repeat(4 * HEADER_FIELD_BYTES);
    let artist = "a".repeat(2 * HEADER_FIELD_BYTES);
    let text = format!("#PLAYER 1\n#TITLE {title}\n#ARTIST {artist}\n#GENRE Short\n");
    fx.write("long.bms", text.as_bytes());
    let (lib, _) = fx.open();
    assert_eq!(scan(&lib, std::slice::from_ref(&fx.root)).read, 1);
    let header = lib.charts().unwrap().remove(0).header;
    let kept = HEADER_FIELD_BYTES / 3;
    assert_eq!(header.title, Some("あ".repeat(kept)));
    assert_eq!(header.artist, Some("a".repeat(HEADER_FIELD_BYTES)));
    assert_eq!(header.genre.as_deref(), Some("Short"));
}

#[test]
fn oversized_file_is_skipped() {
    let fx = Fixture::new();
    let cap = bms_parser::Limits::default().max_file_bytes;
    let mut big = chart_text("Big").into_bytes();
    big.resize(cap + 1, b'\n');
    fx.write("big.bms", &big);
    let mut edge = chart_text("Edge").into_bytes();
    edge.resize(cap, b'\n');
    let edge_path = fx.write("edge.bms", &edge);
    let (lib, _) = fx.open();
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read, report.skipped), (2, 1, 1));
    assert_eq!(titles(&lib), vec![(edge_path, "Edge".to_owned())]);
}

#[test]
fn other_schema_version_is_rebuilt() {
    let fx = Fixture::new();
    let chart = fx.write("a.bms", chart_text("Alpha").as_bytes());
    let beside = |suffix: &str| {
        let mut name = fx.db().into_os_string();
        name.push(suffix);
        PathBuf::from(name)
    };
    let saved = |suffix: &str| fx.dir.path().join(format!("saved{suffix}"));
    // An old database whose WAL still holds its last transaction: kept
    // beside a new file, that WAL would bring the old tables back.
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        old.pragma_update(None, "journal_mode", "WAL").unwrap();
        old.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        old.execute_batch(
            "CREATE TABLE charts (path TEXT, title TEXT);
             INSERT INTO charts VALUES ('stale.bms', 'Stale');
             PRAGMA user_version = 3;",
        )
        .unwrap();
        for suffix in ["-wal", "-shm"] {
            fs::copy(beside(suffix), saved(suffix)).unwrap();
        }
    }
    for suffix in ["-wal", "-shm"] {
        fs::copy(saved(suffix), beside(suffix)).unwrap();
    }
    let stale_wal = fs::read(beside("-wal")).unwrap();
    assert!(!stale_wal.is_empty());

    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Rebuilt { old_version: 3 });
    assert!(
        opened
            .to_string()
            .contains(&format!("schema version 3 is not {SCHEMA_VERSION}"))
    );
    assert_ne!(fs::read(beside("-wal")).unwrap_or_default(), stale_wal);
    assert_eq!(lib.charts().unwrap(), Vec::new());
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read), (1, 1), "a full scan");
    assert_eq!(titles(&lib), vec![(chart, "Alpha".to_owned())]);
    drop(lib);

    // The rebuilt file has this build's version and opens as it is.
    let version: i64 = rusqlite::Connection::open(fx.db())
        .unwrap()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Current);
    assert_eq!(titles(&lib).len(), 1);
}

/// A library of schema 4 holds titles as the loader then decoded them, a
/// mostly ASCII Shift_JIS title as windows-1252; opening it under this
/// version rebuilds it, so the next scan reads the unchanged chart again.
#[test]
fn schema_4_reads_shift_jis_titles_again() {
    let fx = Fixture::new();
    let text = chart_text("迎撃-NIGHT SKY PATROL-");
    let (bytes, _, unmappable) = encoding_rs::SHIFT_JIS.encode(&text);
    assert!(!unmappable);
    let chart = fx.write("a.bms", &bytes);
    {
        let (lib, _) = fx.open();
        scan(&lib, std::slice::from_ref(&fx.root));
    }
    let (stored, _) = encoding_rs::WINDOWS_1252.decode_without_bom_handling(&bytes);
    let stored_title = stored
        .lines()
        .find_map(|l| l.strip_prefix("#TITLE "))
        .unwrap()
        .to_owned();
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        old.execute("UPDATE charts SET title = ?1", [&stored_title])
            .unwrap();
        old.pragma_update(None, "user_version", 4).unwrap();
    }

    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Rebuilt { old_version: 4 });
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read), (1, 1), "a full scan");
    assert_eq!(
        titles(&lib),
        vec![(chart, "迎撃-NIGHT SKY PATROL-".to_owned())]
    );
}

/// A chart's BGA flag is its top-level `#BMPxx` definitions'. A library
/// of schema 6 has no such column: opening it under this version rebuilds
/// it, so the next scan reads every chart, its flag included, again.
#[test]
fn schema_6_reads_bga_flags_again() {
    let fx = Fixture::new();
    let with = fx.write(
        "with.bms",
        format!("{}#BMP01 back.bmp\n", chart_text("With")).as_bytes(),
    );
    let without = fx.write("without.bms", chart_text("Without").as_bytes());
    let want = vec![(with, true), (without, false)];
    {
        let (lib, _) = fx.open();
        scan(&lib, std::slice::from_ref(&fx.root));
        assert_eq!(bga_flags(&lib), want);
    }
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        old.execute_batch("ALTER TABLE charts DROP COLUMN bga; PRAGMA user_version = 6;")
            .unwrap();
    }
    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Rebuilt { old_version: 6 });
    assert_eq!(lib.charts().unwrap(), Vec::new());
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read), (2, 2), "a full scan");
    assert_eq!(bga_flags(&lib), want);
}

/// The level and the difficulty read as integer tokens: a signed level
/// sorts by its value, and a fullwidth `#DIFFICULTY` keeps the one before
/// it. A library of schema 10 read them by other rules: opening it under
/// this version rebuilds it, so the next scan reads every chart again.
#[test]
fn schema_10_reads_levels_and_difficulties_again() {
    let fx = Fixture::new();
    // An invisible key 6 object, so both list as 7-key charts.
    let minus = fx.write(
        "minus.bms",
        format!(
            "{}#PLAYLEVEL -1\n#DIFFICULTY 4\n#DIFFICULTY \u{FF13}\n#00138:01\n",
            chart_text("Minus")
        )
        .as_bytes(),
    );
    let seven = fx.write(
        "seven.bms",
        format!("{}#00138:01\n", chart_text("Seven")).as_bytes(),
    );
    let read = |lib: &Library| -> Vec<(PathBuf, Option<String>)> {
        lib.search(&library::Search {
            text: "",
            sort: library::Sort::Level,
            by_folder: false,
            limit: 10,
        })
        .unwrap()
        .into_iter()
        .map(|c| (c.path, c.header.difficulty))
        .collect()
    };
    let want = vec![(minus, Some("4".to_owned())), (seven, None)];
    {
        let (lib, _) = fx.open();
        scan(&lib, std::slice::from_ref(&fx.root));
        assert_eq!(read(&lib), want);
    }
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        old.execute_batch("ALTER TABLE charts DROP COLUMN level; PRAGMA user_version = 10;")
            .unwrap();
    }
    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Rebuilt { old_version: 10 });
    assert_eq!(lib.charts().unwrap(), Vec::new());
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read), (2, 2), "a full scan");
    assert_eq!(read(&lib), want);
}

/// A `#BMPxx` definition with no file name defines no BGA image. A library
/// of schema 11 read the flag by the line's fixed positions: opening it
/// under this version rebuilds it, so the next scan reads every chart's
/// flag again.
#[test]
fn schema_11_reads_bga_flags_again() {
    let fx = Fixture::new();
    let named = fx.write(
        "named.bms",
        format!("{}#BMP01 back.bmp\n", chart_text("Named")).as_bytes(),
    );
    let spaces = fx.write(
        "spaces.bms",
        format!("{}#BMP01  \n", chart_text("Spaces")).as_bytes(),
    );
    let want = vec![(named, true), (spaces, false)];
    {
        let (lib, _) = fx.open();
        scan(&lib, std::slice::from_ref(&fx.root));
        assert_eq!(bga_flags(&lib), want);
    }
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        old.execute_batch("PRAGMA user_version = 11;").unwrap();
    }
    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Rebuilt { old_version: 11 });
    assert_eq!(lib.charts().unwrap(), Vec::new());
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read), (2, 2), "a full scan");
    assert_eq!(bga_flags(&lib), want);
}

/// A measure written only by poor-BGA lines keeps its bar line in the stored
/// preview's tempo rows: at 150 BPM, 200 BPM halfway into measure 1
/// (2 400 ms), so measure 3 starts at 4 200 ms. A library of schema 12
/// stored rows that stopped at the tempo change: opening it under this
/// version rebuilds it, so the next scan stores every chart's profile again.
#[test]
fn schema_12_reads_preview_profiles_again() {
    let fx = Fixture::new();
    fx.write(
        "poor.bms",
        format!("{}#00103:00C8\n#00306:01\n", chart_text("Poor")).as_bytes(),
    );
    let ms = |lib: &Library| -> Vec<u32> {
        let entry = lib.charts().unwrap().remove(0);
        let stored = lib.profile(&entry).unwrap().unwrap();
        stored.rows.unwrap().iter().map(|r| r.ms).collect()
    };
    let want = vec![0, 2_400, 4_200];
    {
        let (lib, _) = fx.open();
        scan(&lib, std::slice::from_ref(&fx.root));
        assert_eq!(ms(&lib), want);
    }
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        old.execute_batch("PRAGMA user_version = 12;").unwrap();
    }
    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Rebuilt { old_version: 12 });
    assert_eq!(lib.charts().unwrap(), Vec::new());
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read), (1, 1), "a full scan");
    assert_eq!(ms(&lib), want);
}

/// Each chart's exact MAIN tempo and its last note's end, which a loading
/// frame reads (design.md "Loading and Song Selection", Summaries): MAIN
/// 150.5 BPM exactly where the preview shows 150, the last note's end
/// before a background sound that outlasts it, the initial tempo as MAIN
/// for a chart of mines alone, and neither for a refused seed-0 branch;
/// and its `#TEXT` and STOP facts, none for the refused branch. A library
/// of schema 14, which had none of these, is refused with the line that
/// says so and rebuilt by a full scan.
#[test]
fn schema_14_reads_main_tempos_and_note_ends_again() {
    let fx = Fixture::new();
    let exact = fx.write(
        "exact.bms",
        b"#WAV01 a.wav\n#BPM 150.5\n#00111:0101\n#00201:01\n",
    );
    // A `#TEXT` shown and a one-beat STOP before the last note.
    let facts = fx.write(
        "facts.bms",
        b"#BPM 120\n#TEXT01 hi\n#STOP01 48\n#00109:01\n#00199:01\n#00111:01\n#00211:01\n",
    );
    let mines = fx.write("mines.bms", b"#BPM 133.25\n#001D1:01\n");
    let refused = fx.write(
        "refused.bms",
        b"#BPM 120\n#00111:01\n#RANDOM 2\n#IF 2\n#LNTYPE 2\n#ENDIF\n",
    );
    let tempo = |milli| bms_model::Tempo::from_milli(milli).unwrap();
    // At 150.5 BPM a beat is 60 000 000 / 150.5 µs: the last note at
    // beat 6, the background sound at beat 8.
    let beat = |n: i64| bms_model::TimeUs(n * 120_000_000 / 301);
    // The mine at beat 4 of 133.25 BPM, floored.
    let mine = bms_model::TimeUs(1_801_125);
    let read = |lib: &Library| {
        lib.charts()
            .unwrap()
            .into_iter()
            .map(|c| {
                let ends = c.summary.map(|s| (s.last_note_end, s.length));
                let facts = c.facts.map(|f| (f.text, f.stop));
                let main = c.info.and_then(|i| i.main_bpm);
                (c.path, c.tempo_main, ends, main, facts)
            })
            .collect::<Vec<_>>()
    };
    // At 120 BPM the last note at beat 8, half a second later for the STOP.
    let stopped = bms_model::TimeUs(4_500_000);
    let want = vec![
        (
            exact,
            Some(tempo(150_500)),
            Some((beat(6), beat(8))),
            Some(150),
            Some((false, false)),
        ),
        (
            facts,
            Some(tempo(120_000)),
            Some((stopped, stopped)),
            Some(120),
            Some((true, true)),
        ),
        (
            mines,
            Some(tempo(133_250)),
            Some((mine, mine)),
            Some(0),
            Some((false, false)),
        ),
        (refused, None, None, None, None),
    ];
    {
        let (lib, _) = fx.open();
        scan(&lib, std::slice::from_ref(&fx.root));
        assert_eq!(read(&lib), want);
    }
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        old.execute_batch(
            "ALTER TABLE charts DROP COLUMN tempo_main;
             ALTER TABLE charts DROP COLUMN last_note_end_us;
             ALTER TABLE charts DROP COLUMN has_text;
             ALTER TABLE charts DROP COLUMN has_stop;
             PRAGMA user_version = 14;",
        )
        .unwrap();
    }
    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Rebuilt { old_version: 14 });
    assert_eq!(
        opened.to_string(),
        format!(
            "library: schema version 14 is not {SCHEMA_VERSION}; \
             the database was deleted and is rebuilt by a full scan"
        )
    );
    assert_eq!(lib.charts().unwrap(), Vec::new());
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read), (4, 4), "a full scan");
    assert_eq!(read(&lib), want);
}

/// A row an older loader version wrote, holding that version's reading of
/// an unchanged file, is read again by the next scan, and only that row.
#[test]
fn a_row_of_an_older_loader_version_is_read_again() {
    let fx = Fixture::new();
    let changed = fx.write(
        "changed.bms",
        format!(
            "{}#DIFFICULTY 4\n#DIFFICULTY broken\n#BMP01 back.bmp\n",
            chart_text("Changed")
        )
        .as_bytes(),
    );
    let plain = fx.write("plain.bms", chart_text("Plain").as_bytes());
    let read = |lib: &Library| -> Vec<(PathBuf, Option<String>, bool)> {
        lib.charts()
            .unwrap()
            .into_iter()
            .map(|c| (c.path, c.header.difficulty, c.bga))
            .collect()
    };
    let want = vec![
        (changed.clone(), Some("4".to_owned()), true),
        (plain.clone(), None, false),
    ];
    let (lib, _) = fx.open();
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(read(&lib), want);
    // What version 9 wrote for the changed file, stamped with it.
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        let n = old
            .execute(
                "UPDATE charts SET loader = 9, difficulty = 'broken', bga = 0 WHERE path = ?1",
                [changed.to_string_lossy()],
            )
            .unwrap();
        assert_eq!(n, 1);
    }
    assert_eq!(
        read(&lib)[0],
        (changed.clone(), Some("broken".to_owned()), false)
    );
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read), (2, 1), "only the old row");
    assert_eq!(read(&lib), want);
}

/// A loudness row is found by its whole key, and by nothing less: a change
/// of any part misses. Storing a row of other versions removes every row of
/// the old ones, and a row survives reopening and rescanning.
#[test]
fn loudness_round_trips_by_its_whole_key() {
    use library::{LoudnessKey, LoudnessRow};
    let fx = Fixture::new();
    fx.write("a.bms", chart_text("Alpha").as_bytes());
    let (mut lib, _) = fx.open();
    let key = LoudnessKey {
        chart_sha256: [1; 32],
        loader_version: 10,
        sounds: [2; 32],
        mixer_version: 1,
        analysis_version: 1,
        rate: 48_000,
    };
    let row = LoudnessRow {
        integrated: Some(-14.25),
        true_peak: 1.5,
        over_range: false,
    };
    assert_eq!(lib.loudness(&key).unwrap(), None);
    lib.store_loudness(&key, &row).unwrap();
    assert_eq!(lib.loudness(&key).unwrap(), Some(row));
    let others = [
        LoudnessKey {
            chart_sha256: [9; 32],
            ..key
        },
        LoudnessKey {
            loader_version: 11,
            ..key
        },
        LoudnessKey {
            sounds: [9; 32],
            ..key
        },
        LoudnessKey {
            mixer_version: 2,
            ..key
        },
        LoudnessKey {
            analysis_version: 2,
            ..key
        },
        LoudnessKey {
            rate: 44_100,
            ..key
        },
    ];
    for other in &others {
        assert_eq!(lib.loudness(other).unwrap(), None, "{other:?}");
    }
    // Silence (no integrated loudness) and an over-range row round-trip;
    // a store replaces the row of its key.
    let silent = LoudnessRow {
        integrated: None,
        true_peak: 0.0,
        over_range: false,
    };
    let over = LoudnessKey {
        sounds: [3; 32],
        ..key
    };
    let loud = LoudnessRow {
        integrated: Some(29.5),
        true_peak: 40.0,
        over_range: true,
    };
    lib.store_loudness(&over, &loud).unwrap();
    lib.store_loudness(&key, &silent).unwrap();
    assert_eq!(lib.loudness(&key).unwrap(), Some(silent));
    assert_eq!(lib.loudness(&over).unwrap(), Some(loud));
    // Kept across a scan and a reopening.
    scan(&lib, std::slice::from_ref(&fx.root));
    drop(lib);
    let (mut lib, opened) = fx.open();
    assert_eq!(opened, Opened::Current);
    assert_eq!(lib.loudness(&key).unwrap(), Some(silent));
    // Another mixer version's row prunes both of version 1.
    let newer = LoudnessKey {
        mixer_version: 2,
        ..key
    };
    lib.store_loudness(&newer, &row).unwrap();
    assert_eq!(lib.loudness(&newer).unwrap(), Some(row));
    assert_eq!(lib.loudness(&key).unwrap(), None);
    assert_eq!(lib.loudness(&over).unwrap(), None);
}

#[test]
fn schema_16_loudness_by_draw_is_rebuilt() {
    use library::{LoudnessKey, LoudnessRow};
    let fx = Fixture::new();
    fx.write("a.bms", chart_text("Alpha").as_bytes());
    drop(fx.open());
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        old.execute_batch(
            "DROP TABLE loudness;
             CREATE TABLE loudness (
                 resolved_hash BLOB NOT NULL CHECK (length(resolved_hash) = 32),
                 sounds BLOB NOT NULL CHECK (length(sounds) = 32),
                 mixer_version INTEGER NOT NULL,
                 analysis_version INTEGER NOT NULL,
                 rate INTEGER NOT NULL,
                 integrated REAL,
                 true_peak REAL NOT NULL,
                 over_range INTEGER NOT NULL,
                 PRIMARY KEY (resolved_hash, sounds, mixer_version, analysis_version, rate)
             ) WITHOUT ROWID;
             INSERT INTO loudness VALUES (zeroblob(32), zeroblob(32), 1, 1, 48000, -14.0, 1.0, 0);
             PRAGMA user_version = 16;",
        )
        .unwrap();
    }
    let (mut lib, opened) = fx.open();
    assert_eq!(opened, Opened::Rebuilt { old_version: 16 });
    let key = LoudnessKey {
        chart_sha256: [0; 32],
        loader_version: 10,
        sounds: [0; 32],
        mixer_version: 1,
        analysis_version: 1,
        rate: 48_000,
    };
    assert_eq!(lib.loudness(&key).unwrap(), None);
    let row = LoudnessRow {
        integrated: Some(-20.0),
        true_peak: 0.5,
        over_range: false,
    };
    lib.store_loudness(&key, &row).unwrap();
    assert_eq!(lib.loudness(&key).unwrap(), Some(row));
}

#[test]
fn thread_start_hook_runs_first_on_the_scan_thread() {
    use std::sync::{Arc, Mutex};
    let fx = Fixture::new();
    fx.write("a.bms", chart_text("Alpha").as_bytes());
    let (lib, _) = fx.open();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    let options = ScanOptions {
        on_thread_start: Some(Arc::new(move || {
            let name = std::thread::current().name().map(str::to_owned);
            record.lock().unwrap().push(name);
        })),
        ..ScanOptions::default()
    };
    lib.scan(std::slice::from_ref(&fx.root), options)
        .unwrap()
        .finish()
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), [Some("library-scan".to_owned())]);
}

/// A scan whose thread is stuck (here at its start hook, as on a stalled
/// file system) is stopped within the bound and left to end on its own:
/// until it does, its lock keeps the database refused to another opening,
/// even with the library dropped; once it ends, the database opens again.
#[test]
fn a_stuck_scan_stops_within_its_bound_and_keeps_the_lock() {
    use std::sync::{Arc, Condvar, Mutex};

    let dir = TempDir::new().unwrap();
    let charts = dir.path().join("charts");
    fs::create_dir_all(&charts).unwrap();
    fs::write(charts.join("a.bms"), chart_text("a")).unwrap();
    let db = dir.path().join("library.db");
    let (lib, _) = Library::open(&db).unwrap();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let held = Arc::clone(&gate);
    let options = ScanOptions {
        on_thread_start: Some(Arc::new(move || {
            let (open, changed) = &*held;
            let mut open = open.lock().unwrap();
            while !*open {
                open = changed.wait(open).unwrap();
            }
        })),
        ..ScanOptions::default()
    };
    let scan = lib.scan(&[charts], options).unwrap();
    let started = std::time::Instant::now();
    assert!(!scan.stop_within(Duration::from_millis(100)));
    assert!(started.elapsed() < Duration::from_secs(5));
    drop(lib);
    assert!(matches!(
        Library::open(&db),
        Err(library::LibraryError::AlreadyOpen { .. })
    ));
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match Library::open(&db) {
            Ok(_) => break,
            Err(library::LibraryError::AlreadyOpen { .. }) => {
                assert!(std::time::Instant::now() < deadline, "the lock stayed");
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// A scan whose work is done but whose thread does not exit (a start hook
/// left a thread-local whose destructor blocks) is stopped within the
/// bound: the stop waits for the work, never for the thread.
#[test]
fn a_stop_waits_for_the_work_not_the_thread() {
    use std::sync::{Arc, Condvar, Mutex};

    type Gate = Arc<(Mutex<bool>, Condvar)>;

    /// Blocks its thread's exit until the gate opens.
    struct Blocks(Gate);

    impl Drop for Blocks {
        fn drop(&mut self) {
            let (open, changed) = &*self.0;
            let mut open = open.lock().unwrap();
            while !*open {
                open = changed.wait(open).unwrap();
            }
        }
    }

    thread_local! {
        static HELD: std::cell::RefCell<Option<Blocks>> = const { std::cell::RefCell::new(None) };
    }

    let dir = TempDir::new().unwrap();
    let charts = dir.path().join("charts");
    fs::create_dir_all(&charts).unwrap();
    fs::write(charts.join("a.bms"), chart_text("a")).unwrap();
    let (lib, _) = Library::open(&dir.path().join("library.db")).unwrap();
    let gate: Gate = Arc::default();
    let held = Arc::clone(&gate);
    let options = ScanOptions {
        on_thread_start: Some(Arc::new(move || {
            HELD.with(|h| *h.borrow_mut() = Some(Blocks(Arc::clone(&held))));
        })),
        ..ScanOptions::default()
    };
    let scan = lib.scan(&[charts], options).unwrap();
    assert!(scan.wait_finished(Duration::from_secs(10)));
    let started = std::time::Instant::now();
    assert!(scan.stop_within(Duration::from_millis(100)));
    assert!(started.elapsed() < Duration::from_secs(5));
    // The thread exits once its thread-local can go.
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
}

/// Each chart's rank as the beatoraja-style header policy reads its seed-0
/// branch: a `#RANK` as written, a `#DEFEXRANK` in thousandths, no header
/// a known "none", a refused branch unknown; a changed file's rank follows
/// it, and a row of an unknown kind reads unknown.
#[test]
fn the_scan_stores_each_charts_rank() {
    use rules::JudgeRank::{DefExRankMilli, Rank};
    let fx = Fixture::new();
    let body = "#BPM 120\n#00111:01\n";
    for (name, head) in [
        ("a-rank0.bms", "#RANK 0\n"),
        ("b-none.bms", ""),
        ("c-defex1.bms", "#DEFEXRANK 1\n"),
        ("d-defex120.bms", "#DEFEXRANK 120.5\n"),
    ] {
        fx.write(name, format!("{head}{body}").as_bytes());
    }
    fx.write("e-refused.bms", b"#RANK 3\n#BPM 0\n#00138:01\n");
    let ranks =
        |lib: &Library| -> Vec<_> { lib.charts().unwrap().into_iter().map(|c| c.rank).collect() };
    let (lib, _) = fx.open();
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(
        ranks(&lib),
        [
            Some(Some(Rank(0))),
            Some(None),
            Some(Some(DefExRankMilli(1_000))),
            Some(Some(DefExRankMilli(120_500))),
            None,
        ]
    );
    // A changed file (another size): its rank follows it.
    fx.write(
        "a-rank0.bms",
        format!("#RANK 3\n{body}#00112:01\n").as_bytes(),
    );
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(ranks(&lib)[0], Some(Some(Rank(3))), "the old rank kept");
    drop(lib);
    {
        let db = rusqlite::Connection::open(fx.db()).unwrap();
        db.execute_batch("UPDATE charts SET rank_kind = 7 WHERE path LIKE '%b-none.bms';")
            .unwrap();
    }
    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Current);
    assert_eq!(ranks(&lib)[1], None, "an unknown kind");
}

/// A file of schema 7, the version before the ranks, is rebuilt: its
/// charts are read again, with their ranks.
#[test]
fn schema_7_reads_ranks_again() {
    let fx = Fixture::new();
    fx.write("a.bms", b"#RANK 1\n#BPM 120\n#00111:01\n");
    {
        let (lib, _) = fx.open();
        scan(&lib, std::slice::from_ref(&fx.root));
    }
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        old.execute_batch(
            "ALTER TABLE charts DROP COLUMN rank_kind;
             ALTER TABLE charts DROP COLUMN rank_value;
             PRAGMA user_version = 7;",
        )
        .unwrap();
    }
    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Rebuilt { old_version: 7 });
    assert_eq!(lib.charts().unwrap(), Vec::new());
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read), (1, 1), "a full scan");
    assert_eq!(
        lib.charts().unwrap()[0].rank,
        Some(Some(rules::JudgeRank::Rank(1)))
    );
}

fn named(name: &str) -> Name {
    Name::Named(name.to_owned())
}

fn images(lib: &Library) -> Vec<Option<ChartNames>> {
    lib.charts()
        .unwrap()
        .into_iter()
        .map(|c| c.images)
        .collect()
}

/// The scan stores the stage file and banner names of the seed-0 branch's
/// labels, as written (trimmed): both, neither, a `#RANDOM` branch's, and
/// none for a refused branch; a changed file's names follow it.
#[test]
fn the_scan_stores_each_charts_image_names() {
    let fx = Fixture::new();
    let body = "#BPM 120\n#00111:01\n";
    fx.write(
        "a-both.bms",
        format!("#STAGEFILE  st\\age.png \n#BANNER ban.bmp\n{body}").as_bytes(),
    );
    fx.write("b-neither.bms", format!("#STAGEFILE \n{body}").as_bytes());
    // Seed 0 draws 2 from `#RANDOM 2`.
    fx.write(
        "c-random.bms",
        format!(
            "#BANNER top.png\n#RANDOM 2\n#IF 1\n#STAGEFILE one.png\n#ENDIF\n\
             #IF 2\n#STAGEFILE two.png\n#ENDIF\n#ENDRANDOM\n{body}"
        )
        .as_bytes(),
    );
    fx.write("d-refused.bms", b"#STAGEFILE a.png\n#BPM 0\n#00138:01\n");
    let (lib, _) = fx.open();
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(
        images(&lib),
        [
            Some(ChartNames {
                stagefile: named("st\\age.png"),
                banner: named("ban.bmp"),
                preview: Name::None,
            }),
            Some(ChartNames {
                stagefile: Name::None,
                banner: Name::None,
                preview: Name::None,
            }),
            Some(ChartNames {
                stagefile: named("two.png"),
                banner: named("top.png"),
                preview: Name::None,
            }),
            None,
        ]
    );
    // A changed file (another size): its names follow it.
    fx.write(
        "a-both.bms",
        format!("#BANNER other.jpg\n{body}#00112:01\n").as_bytes(),
    );
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(
        images(&lib)[0],
        Some(ChartNames {
            stagefile: Name::None,
            banner: named("other.jpg"),
            preview: Name::None,
        }),
        "the old names kept"
    );
}

/// An image name of `IMAGE_NAME_BYTES` is kept whole; one byte more is
/// stored as overlong, never cut to the header cap, whose prefix would name
/// another file; each name's overlength is its own.
#[test]
fn an_overlong_image_name_is_stored_overlong_never_shortened() {
    assert_eq!(IMAGE_NAME_BYTES, HEADER_FIELD_BYTES, "a cut would fit");
    let fx = Fixture::new();
    let at = format!("{}.png", "a".repeat(IMAGE_NAME_BYTES - 4));
    let over = format!("{}.png", "a".repeat(IMAGE_NAME_BYTES + 1 - 4));
    let body = "#BPM 120\n#00111:01\n";
    fx.write(
        "a.bms",
        format!("#STAGEFILE {at}\n#BANNER {over}\n{body}").as_bytes(),
    );
    fx.write(
        "b.bms",
        format!("#STAGEFILE {over}\n#BANNER b.png\n{body}").as_bytes(),
    );
    let (lib, _) = fx.open();
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(
        images(&lib),
        [
            Some(ChartNames {
                stagefile: Name::Named(at),
                banner: Name::Overlong,
                preview: Name::None,
            }),
            Some(ChartNames {
                stagefile: Name::Overlong,
                banner: named("b.png"),
                preview: Name::None,
            }),
        ]
    );
}

/// A file of schema 8, the version before the image names, is rebuilt: its
/// charts are read again, with their names.
#[test]
fn schema_8_reads_image_names_again() {
    let fx = Fixture::new();
    fx.write("a.bms", b"#STAGEFILE s.png\n#BPM 120\n#00111:01\n");
    {
        let (lib, _) = fx.open();
        scan(&lib, std::slice::from_ref(&fx.root));
    }
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        old.execute_batch(
            "ALTER TABLE charts DROP COLUMN stagefile;
             ALTER TABLE charts DROP COLUMN banner;
             ALTER TABLE charts DROP COLUMN image_names;
             PRAGMA user_version = 8;",
        )
        .unwrap();
    }
    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Rebuilt { old_version: 8 });
    assert_eq!(lib.charts().unwrap(), Vec::new());
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read), (1, 1), "a full scan");
    assert_eq!(
        images(&lib),
        [Some(ChartNames {
            stagefile: named("s.png"),
            banner: Name::None,
            preview: Name::None,
        })]
    );
}

#[test]
fn the_scan_stores_each_charts_preview_sound_name() {
    let fx = Fixture::new();
    let body = "#BPM 120\n#00111:01\n";
    let over = format!("{}.ogg", "p".repeat(IMAGE_NAME_BYTES + 1 - 4));
    fx.write(
        "a-named.bms",
        format!("#PREVIEW  pre\\view.ogg \n{body}").as_bytes(),
    );
    fx.write("b-none.bms", body.as_bytes());
    fx.write("c-over.bms", format!("#PREVIEW {over}\n{body}").as_bytes());
    fx.write("d-refused.bms", b"#PREVIEW p.ogg\n#BPM 0\n#00138:01\n");
    let (lib, _) = fx.open();
    scan(&lib, std::slice::from_ref(&fx.root));
    let previews = |lib: &Library| {
        images(lib)
            .into_iter()
            .map(|n| n.map(|n| n.preview))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        previews(&lib),
        [
            Some(named("pre\\view.ogg")),
            Some(Name::None),
            Some(Name::Overlong),
            None,
        ]
    );
    fx.write(
        "a-named.bms",
        format!("#PREVIEW other.wav\n{body}#00112:01\n").as_bytes(),
    );
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(previews(&lib)[0], Some(named("other.wav")));
}

/// Fixture A as a file: 240 BPM, so a measure is a second, holding 5, 13,
/// 11 and 10 key taps, `#TOTAL 200`.
const PREVIEWED: &str = "#BPM 240\n#TOTAL 200\n#00011:0101010101\n\
     #00111:01010101010101010101010101\n#00211:0101010101010101010101\n\
     #00311:01010101010101010101\n";

fn rows_in(db: &std::path::Path, table: &str) -> i64 {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

/// The scan stores each chart's previewed values and its profile, the
/// loader's, stamped with the file it was read from.
#[test]
fn the_scan_stores_each_charts_previews() {
    let fx = Fixture::new();
    let path = fx.write("a.bms", PREVIEWED.as_bytes());
    let (lib, _) = fx.open();
    scan(&lib, std::slice::from_ref(&fx.root));
    let entry = lib.charts().unwrap().remove(0);
    assert_eq!(
        entry.info,
        Some(library::ChartInfoView {
            key_taps: 39,
            key_longs: 0,
            scratch_taps: 0,
            scratch_longs: 0,
            density_peak: 13,
            density_end: 10,
            density_end_hundredths: 50,
            density_average: 9,
            density_average_hundredths: 75,
            total: 200,
            main_bpm: Some(240),
        })
    );
    let stored = lib.profile(&entry).unwrap().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let loaded = bms_parser::load_bms(
        PREVIEWED.as_bytes(),
        dir.path(),
        &bms_parser::LoadOptions::default(),
    )
    .unwrap();
    assert_eq!(stored.bins, loaded.profile.bins());
    assert_eq!(stored.bin_seconds, loaded.profile.bin_seconds());
    assert_eq!(
        stored.rows.as_deref(),
        Some(loaded.profile.speeds().to_vec().as_slice())
    );
    let taps: Vec<_> = stored.bins.iter().map(|b| b[bms_model::KEY_TAP]).collect();
    assert_eq!(taps, [5, 13, 11, 10, 0]);

    // Another file's stamp, or another loader's, is no profile.
    let mut other = entry.clone();
    other.sha256[0] ^= 1;
    assert_eq!(lib.profile(&other).unwrap(), None);
    {
        let conn = rusqlite::Connection::open(fx.db()).unwrap();
        conn.execute("UPDATE profiles SET loader = loader + 1", [])
            .unwrap();
    }
    assert_eq!(lib.profile(&entry).unwrap(), None);

    // A changed file is read again, its values and profile with it.
    fs::write(&path, "#BPM 240\n#00011:0101\n").unwrap();
    scan(&lib, std::slice::from_ref(&fx.root));
    let entry = lib.charts().unwrap().remove(0);
    let info = entry.info.unwrap();
    assert_eq!((info.key_taps, info.density_peak, info.total), (2, 2, 260));
    let stored = lib.profile(&entry).unwrap().unwrap();
    assert_eq!(stored.bins.len(), 2);
}

/// A refused seed-0 branch keeps its chart row, listed, with no values and
/// no profile row; only a removed file's row goes, its profile with it.
#[test]
fn a_refused_branch_keeps_its_row_without_previews() {
    let fx = Fixture::new();
    let path = fx.write("a.bms", PREVIEWED.as_bytes());
    let (lib, _) = fx.open();
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(rows_in(&fx.db(), "profiles"), 1);
    // Seed 0 draws 2 from `#RANDOM 2`, whose branch the loader refuses.
    let branch = "#BPM 120\n#00111:01\n#00138:01\n#RANDOM 2\n#IF 2\n#LNTYPE 2\n#ENDIF\n";
    fs::write(&path, branch).unwrap();
    scan(&lib, std::slice::from_ref(&fx.root));
    let entries = lib.charts().unwrap();
    assert_eq!(entries.len(), 1, "still listed");
    assert_eq!(entries[0].info, None);
    assert_eq!(lib.profile(&entries[0]).unwrap(), None);
    assert_eq!(rows_in(&fx.db(), "profiles"), 0, "the profile row goes");

    fs::write(&path, PREVIEWED).unwrap();
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(rows_in(&fx.db(), "profiles"), 1);
    fs::remove_file(&path).unwrap();
    scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!(lib.charts().unwrap(), Vec::new());
    assert_eq!(rows_in(&fx.db(), "profiles"), 0, "removed with its chart");
}

/// A file of schema 9, the version before the previews, is rebuilt: its
/// charts are read again, with their values and profiles.
#[test]
fn schema_9_reads_previews_again() {
    let fx = Fixture::new();
    fx.write("a.bms", PREVIEWED.as_bytes());
    {
        let (lib, _) = fx.open();
        scan(&lib, std::slice::from_ref(&fx.root));
    }
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        let mut drop = String::from("DROP TABLE profiles;");
        for column in [
            "key_taps",
            "key_longs",
            "scratch_taps",
            "scratch_longs",
            "density_peak",
            "density_end",
            "density_end_x100",
            "density_average",
            "density_average_x100",
            "gauge_total",
            "main_bpm",
        ] {
            drop.push_str(&format!("ALTER TABLE charts DROP COLUMN {column};"));
        }
        drop.push_str("PRAGMA user_version = 9;");
        old.execute_batch(&drop).unwrap();
    }
    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Rebuilt { old_version: 9 });
    assert_eq!(lib.charts().unwrap(), Vec::new());
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read), (1, 1), "a full scan");
    let entry = lib.charts().unwrap().remove(0);
    assert_eq!(entry.info.map(|i| i.density_peak), Some(13));
    assert!(lib.profile(&entry).unwrap().is_some());
}

/// Fixture C: the exact MAIN reaches the stored profile, a fractional one
/// included, while number 92 shows it truncated; a chart of mines alone
/// stores none weighted and shows 0.
#[test]
fn the_exact_main_tempo_is_stored() {
    let fx = Fixture::new();
    fx.write("c/c.bms", b"#BPM 180.5\n#00011:01010101\n");
    fx.write("m/m.bms", b"#BPM 150\n#000D1:010101\n");
    let (lib, _) = fx.open();
    scan(&lib, std::slice::from_ref(&fx.root));
    let entries = lib.charts().unwrap();
    let main = |name: &str| {
        let entry = entries.iter().find(|e| e.path.ends_with(name)).unwrap();
        let stored = lib.profile(entry).unwrap().unwrap().main;
        (entry.info.unwrap().main_bpm, stored)
    };
    let exact = bms_model::Tempo::from_milli(180_500).unwrap();
    assert_eq!(main("c.bms"), (Some(180), Some(Some(exact))));
    assert_eq!(main("m.bms"), (Some(0), Some(None)));
}

/// Fixtures H and SC through the scan: a hidden note lengthens the stored
/// bins, and the stored rows carry the scroll factor.
#[test]
fn the_scan_stores_the_preview_profile() {
    let fx = Fixture::new();
    fx.write(
        "h.bms",
        b"#BPM 240\n#00011:010101010101010101\n#00431:0001000000\n#SCROLL01 0.5\n#001SC:01\n",
    );
    let (lib, _) = fx.open();
    scan(&lib, std::slice::from_ref(&fx.root));
    let entry = lib.charts().unwrap().remove(0);
    let info = entry.info.unwrap();
    assert_eq!(
        (info.density_average, info.density_average_hundredths),
        (1, 50)
    );
    let stored = lib.profile(&entry).unwrap().unwrap();
    assert_eq!(stored.bins.len(), 6);
    assert_eq!(stored.length_ms, 4_200);
    let rows = stored.rows.unwrap();
    assert_eq!(rows[1].ms, 1_000);
    assert_eq!(rows[1].scroll, bms_model::SCROLL_ONE / 2);
    assert_eq!(rows.last().unwrap().ms, 4_200);
}

/// A chart of `notes` taps on key 1, sixteen a measure from measure 1, after
/// `head`'s header lines, with `extra` channel lines in measure 0; an
/// invisible key 6 object there lists it as 7-key.
fn notes_chart(head: &str, notes: usize, extra: &str) -> String {
    let mut text = format!("#BPM 150\n{head}#00038:01\n{extra}");
    for (measure, start) in (0..notes).step_by(16).enumerate() {
        let taps = (notes - start).min(16);
        text.push_str(&format!("#{:03}11:{}\n", measure + 1, "01".repeat(taps)));
    }
    text
}

/// Scans `charts` (file stem, text) and returns each one's stored
/// difficulty with its stem, in path order.
fn difficulties(charts: &[(&str, String)]) -> Vec<(String, u8)> {
    let fx = Fixture::new();
    for (stem, text) in charts {
        fx.write(&format!("{stem}.bms"), text.as_bytes());
    }
    let (lib, _) = fx.open();
    scan(&lib, std::slice::from_ref(&fx.root));
    lib.charts()
        .unwrap()
        .into_iter()
        .map(|c| {
            let stem = c.path.file_stem().unwrap().to_str().unwrap().to_owned();
            (stem, c.difficulty)
        })
        .collect()
}

/// Asserts that scanning `cases` (file stem, text, difficulty) stores each
/// difficulty.
fn assert_difficulties(cases: &[(&str, String, u8)]) {
    let charts: Vec<_> = cases.iter().map(|(s, t, _)| (*s, t.clone())).collect();
    let mut want: Vec<_> = cases
        .iter()
        .map(|(s, _, d)| ((*s).to_owned(), *d))
        .collect();
    want.sort();
    assert_eq!(difficulties(&charts), want);
}

/// A `#DIFFICULTY` that reads as an integer other than 0 is kept whatever
/// the subtitle, title or note count say: 1 to 5 as it is, any other as
/// none (0). One that reads 0, and one that does not read, is inferred,
/// here from the subtitle or the note count.
#[test]
fn a_declared_difficulty_is_kept() {
    let chart = |head: &str| notes_chart(head, 10, "");
    assert_difficulties(&[
        ("three", chart("#DIFFICULTY 3\n#SUBTITLE another\n"), 3),
        ("plus", chart("#DIFFICULTY +5\n#TITLE beginner\n"), 5),
        ("lead", chart("#DIFFICULTY 05\n"), 5),
        ("two", notes_chart("#DIFFICULTY 2\n", 2_000, ""), 2),
        ("six", chart("#DIFFICULTY 6\n#SUBTITLE beginner\n"), 0),
        ("minus", chart("#DIFFICULTY -1\n#SUBTITLE hyper\n"), 0),
        ("zero", chart("#DIFFICULTY 0\n#SUBTITLE another\n"), 4),
        ("word", chart("#DIFFICULTY x\n#SUBTITLE hyper\n"), 3),
        ("wide", chart("#DIFFICULTY \u{FF14}\n"), 1),
    ]);
}

/// Without `#DIFFICULTY`, the subtitle's first keyword step gives the
/// difficulty, in any case; without one there, the title's; the steps go
/// in their order whatever the text's, and a subtitle's keyword wins over
/// a title's earlier one. The note count (2 000, else 10) would give
/// another difficulty in each case.
// Source: SF-021
#[test]
fn an_undeclared_difficulty_follows_the_subtitle_then_the_title() {
    let many = |head: &str| notes_chart(head, 2_000, "");
    let few = |head: &str| notes_chart(head, 10, "");
    assert_difficulties(&[
        ("s1", many("#TITLE Song\n#SUBTITLE Beginner\n"), 1),
        ("s2", many("#TITLE Song\n#SUBTITLE [NORMAL]\n"), 2),
        ("s3", many("#TITLE Song\n#SUBTITLE hyper\n"), 3),
        ("s4", few("#TITLE Song\n#SUBTITLE ANOTHER\n"), 4),
        ("s5", few("#TITLE Song\n#SUBTITLE Insane\n"), 5),
        ("s5b", few("#TITLE Song\n#SUBTITLE LEGGENDARIA\n"), 5),
        ("order", few("#SUBTITLE another / normal\n"), 2),
        ("t1", many("#TITLE Song (beginner)\n#SUBTITLE -\n"), 1),
        ("t3", many("#TITLE Song HYPER\n"), 3),
        ("t4", few("#TITLE Song [Another]\n#SUBTITLE remix\n"), 4),
        ("t5", few("#TITLE insane song\n"), 5),
        (
            "both",
            few("#TITLE Song [BEGINNER]\n#SUBTITLE another\n"),
            4,
        ),
    ]);
}

/// Without `#DIFFICULTY` or a keyword, the note count of the seed-0
/// summary gives the difficulty: below 250 1, below 600 2, below 1 000 3,
/// below 2 000 4, else 5. A long note counts once and a mine not at all.
/// A chart whose seed-0 branch the loader refuses has no count: its
/// keyword still gives a difficulty, and without one it has none.
// Source: SF-021
#[test]
fn an_undeclared_difficulty_follows_the_note_count() {
    let plain = |notes| notes_chart("#TITLE Song\n", notes, "");
    // A long note on key 2 and a mine on key 3.
    let held = |notes| notes_chart("#TITLE Song\n", notes, "#00052:0101\n#000D3:01\n");
    let refused = "#BPM 120\n#00111:01\n#00138:01\n#RANDOM 2\n#IF 2\n#LNTYPE 2\n#ENDIF\n";
    assert_difficulties(&[
        ("n0249", plain(249), 1),
        ("n0250", plain(250), 2),
        ("n0599", plain(599), 2),
        ("n0600", plain(600), 3),
        ("n0999", plain(999), 3),
        ("n1000", plain(1_000), 4),
        ("n1999", plain(1_999), 4),
        ("n2000", plain(2_000), 5),
        ("held249", held(248), 1),
        ("held250", held(249), 2),
        ("refused", refused.to_owned(), 0),
        ("refused3", format!("#SUBTITLE hyper\n{refused}"), 3),
    ]);
}

/// A library of schema 13 stored no difficulty: opening it under this
/// version rebuilds it, so the next scan infers every undeclared one.
#[test]
fn schema_13_infers_difficulties_again() {
    let fx = Fixture::new();
    fx.write("a.bms", notes_chart("#SUBTITLE hyper\n", 10, "").as_bytes());
    let stored = |lib: &Library| lib.charts().unwrap()[0].difficulty;
    {
        let (lib, _) = fx.open();
        scan(&lib, std::slice::from_ref(&fx.root));
        assert_eq!(stored(&lib), 3);
    }
    {
        let old = rusqlite::Connection::open(fx.db()).unwrap();
        old.execute_batch(
            "ALTER TABLE charts DROP COLUMN difficulty_level; PRAGMA user_version = 13;",
        )
        .unwrap();
    }
    let (lib, opened) = fx.open();
    assert_eq!(opened, Opened::Rebuilt { old_version: 13 });
    assert_eq!(lib.charts().unwrap(), Vec::new());
    let report = scan(&lib, std::slice::from_ref(&fx.root));
    assert_eq!((report.found, report.read), (1, 1), "a full scan");
    assert_eq!(stored(&lib), 3);
}
