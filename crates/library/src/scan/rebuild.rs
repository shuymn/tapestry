use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use bms_parser::Limits;
use replay::verify::{self, VerifyError};
use replay::{DecodeLimits, PlayRecord};
use rusqlite::{Connection, OptionalExtension as _, params};

use super::{Scanner, stamp};
use crate::bests::{self, Contribution, PlayId, Verified};
use crate::db;

pub const BEST_BATCH: usize = 64;
pub const REBUILD_MEMORY: usize = 512 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Missing,
    Unreadable,
    Decode,
    Evaluator,
    PresetCopy,
    Loader,
    ChartNotInLibrary,
    ChartUnreadable,
    Load,
    Resolved,
    Played,
    Transform,
    TooLarge,
    Eval,
    Panicked,
    NoPlayedAttempt,
}

impl Refusal {
    const TABLE: [(Self, &'static str); 16] = [
        (Self::Missing, "missing"),
        (Self::Unreadable, "unreadable"),
        (Self::Decode, "decode"),
        (Self::Evaluator, "evaluator"),
        (Self::PresetCopy, "preset copy"),
        (Self::Loader, "loader"),
        (Self::ChartNotInLibrary, "chart not in library"),
        (Self::ChartUnreadable, "chart unreadable"),
        (Self::Load, "load"),
        (Self::Resolved, "resolved"),
        (Self::Played, "played"),
        (Self::Transform, "transform"),
        (Self::TooLarge, "too large"),
        (Self::Eval, "eval"),
        (Self::Panicked, "panicked"),
        (Self::NoPlayedAttempt, "no played attempt"),
    ];

    fn number(self) -> i64 {
        Self::TABLE
            .iter()
            .position(|&(r, _)| r == self)
            .and_then(|i| i64::try_from(i).ok())
            .unwrap_or(-1)
    }

    fn of_number(n: i64) -> Option<Self> {
        usize::try_from(n)
            .ok()
            .and_then(|i| Self::TABLE.get(i))
            .map(|&(r, _)| r)
    }

    const fn terminal(self) -> bool {
        !matches!(
            self,
            Self::Missing | Self::Unreadable | Self::ChartNotInLibrary | Self::ChartUnreadable
        )
    }

    fn of(e: &VerifyError) -> Self {
        match e {
            VerifyError::NoPlayedAttempt => Self::NoPlayedAttempt,
            VerifyError::UnsupportedEvaluator(_) => Self::Evaluator,
            VerifyError::PresetCopy(_) => Self::PresetCopy,
            VerifyError::UnsupportedLoader(_) => Self::Loader,
            VerifyError::Load(_) => Self::Load,
            VerifyError::ResolvedChartMismatch => Self::Resolved,
            VerifyError::PlayedChartMismatch => Self::Played,
            VerifyError::UnknownTransform { .. } | VerifyError::InvalidTransformedChart(_) => {
                Self::Transform
            }
            VerifyError::Eval(_) | VerifyError::LnModeMismatch { .. } => Self::Eval,
            VerifyError::TooLarge { .. } => Self::TooLarge,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Refusals {
    pub missing: u64,
    pub unreadable: u64,
    pub decode: u64,
    pub evaluator: u64,
    pub preset_copy: u64,
    pub loader: u64,
    pub chart_not_in_library: u64,
    pub chart_unreadable: u64,
    pub load: u64,
    pub resolved: u64,
    pub played: u64,
    pub transform: u64,
    pub too_large: u64,
    pub eval: u64,
    pub panicked: u64,
    pub no_played_attempt: u64,
}

impl Refusals {
    const fn of(&mut self, r: Refusal) -> &mut u64 {
        match r {
            Refusal::Missing => &mut self.missing,
            Refusal::Unreadable => &mut self.unreadable,
            Refusal::Decode => &mut self.decode,
            Refusal::Evaluator => &mut self.evaluator,
            Refusal::PresetCopy => &mut self.preset_copy,
            Refusal::Loader => &mut self.loader,
            Refusal::ChartNotInLibrary => &mut self.chart_not_in_library,
            Refusal::ChartUnreadable => &mut self.chart_unreadable,
            Refusal::Load => &mut self.load,
            Refusal::Resolved => &mut self.resolved,
            Refusal::Played => &mut self.played,
            Refusal::Transform => &mut self.transform,
            Refusal::TooLarge => &mut self.too_large,
            Refusal::Eval => &mut self.eval,
            Refusal::Panicked => &mut self.panicked,
            Refusal::NoPlayedAttempt => &mut self.no_played_attempt,
        }
    }

    fn count(&mut self, r: Refusal) {
        *self.of(r) += 1;
    }

    fn counts(mut self) -> impl Iterator<Item = (&'static str, u64)> {
        Refusal::TABLE
            .map(|(r, name)| (name, *self.of(r)))
            .into_iter()
    }

    #[must_use]
    pub fn total(&self) -> u64 {
        self.counts().map(|(_, n)| n).sum()
    }
}

impl fmt::Display for Refusals {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        for (name, n) in self.counts().filter(|&(_, n)| n > 0) {
            if !first {
                f.write_str(", ")?;
            }
            write!(f, "{name} {n}")?;
            first = false;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BestsReport {
    pub running: bool,
    pub catch_up: bool,
    pub retried: u64,
    pub counted: u64,
    pub already: u64,
    pub skipped_unchanged: u64,
    pub skipped_refused: u64,
    pub refused: Refusals,
    pub commits: u64,
    pub enumeration_complete: bool,
}

#[derive(Debug)]
pub(super) enum Item {
    Counted(Box<Contribution>),
    Restamp(PlayId),
    Refused {
        path: String,
        size: i64,
        mtime_ns: i64,
        reason: Refusal,
        waits_for: Option<[u8; 32]>,
    },
}

enum Outcome {
    Counted(Box<Contribution>),
    Refused(Refusal),
    Stop,
}

enum Flow {
    Go,
    Stop,
}

fn guarded<T>(f: impl FnOnce() -> Result<T, Refusal>) -> Result<T, Refusal> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(Err(Refusal::Panicked))
}

fn read_capped(path: &Path, cap: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn counted_unchanged(
    conn: &Connection,
    path: &str,
    size: i64,
    mtime: i64,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT 1 FROM counted WHERE path = ?1 AND size = ?2 AND mtime_ns = ?3 LIMIT 1",
        params![path, size, mtime],
        |_| Ok(()),
    )
    .optional()
    .map(|r| r.is_some())
}

fn refused_unchanged(
    conn: &Connection,
    path: &str,
    size: i64,
    mtime: i64,
) -> rusqlite::Result<bool> {
    let reason: Option<i64> = conn
        .query_row(
            "SELECT reason FROM refused WHERE path = ?1 AND size = ?2 AND mtime_ns = ?3",
            params![path, size, mtime],
            |r| r.get(0),
        )
        .optional()?;
    Ok(reason
        .and_then(Refusal::of_number)
        .is_some_and(Refusal::terminal))
}

fn is_counted(conn: &Connection, path: &str, body: &[u8; 32]) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT 1 FROM counted WHERE path = ?1 AND body_sha256 = ?2",
        params![path, body],
        |_| Ok(()),
    )
    .optional()
    .map(|r| r.is_some())
}

fn chart_path(conn: &Connection, sha256: &[u8; 32]) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT path FROM charts WHERE sha256 = ?1 ORDER BY path LIMIT 1",
        [sha256],
        |r| r.get(0),
    )
    .optional()
}

fn waiting(conn: &Connection, charts: &HashSet<[u8; 32]>) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn
        .prepare("SELECT path, waits_for FROM refused WHERE waits_for IS NOT NULL ORDER BY path")?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, [u8; 32]>(1)?))
    })?;
    let mut paths = Vec::new();
    for row in rows {
        let (path, hash) = row?;
        if charts.contains(&hash) {
            paths.push(path);
        }
    }
    Ok(paths)
}

fn commit(conn: &mut Connection, items: &[Item], completed: Option<i64>) -> rusqlite::Result<u64> {
    let tx = conn.transaction()?;
    let mut counted = 0;
    for item in items {
        match item {
            Item::Counted(c) => {
                if matches!(bests::ingest(&tx, c)?, bests::Ingested::Counted { .. }) {
                    counted += 1;
                }
            }
            Item::Restamp(id) => bests::restamp(&tx, id)?,
            Item::Refused {
                path,
                size,
                mtime_ns,
                reason,
                waits_for,
            } => {
                tx.execute(
                    "INSERT INTO refused (path, size, mtime_ns, reason, waits_for)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (path) DO UPDATE SET size = excluded.size,
                         mtime_ns = excluded.mtime_ns, reason = excluded.reason,
                         waits_for = excluded.waits_for",
                    params![path, size, mtime_ns, reason.number(), waits_for],
                )?;
            }
        }
    }
    if let Some(r) = completed {
        tx.execute("UPDATE meta SET completed = ?1 WHERE id = 1", [r])?;
    }
    tx.commit()?;
    Ok(counted)
}

struct ChartFile {
    sha256: [u8; 32],
    file: Result<(PathBuf, Vec<u8>), Refusal>,
}

impl Scanner<'_> {
    fn count_bests(&self, f: impl FnOnce(&mut BestsReport)) {
        self.shared.update(|state| f(&mut state.report.bests));
    }

    pub(super) fn commit_bests(&mut self, completed: Option<i64>) -> rusqlite::Result<()> {
        if self.items.is_empty() && completed.is_none() {
            return Ok(());
        }
        #[cfg(test)]
        self.options
            .test
            .bests(super::tests::Step::Commit(self.items.len()));
        let counted = commit(&mut self.conn, &self.items, completed)?;
        self.items.clear();
        self.count_bests(|r| {
            r.counted += counted;
            r.commits += 1;
        });
        Ok(())
    }

    fn push_item(&mut self, item: Item) -> rusqlite::Result<()> {
        self.items.push(item);
        if self.items.len() >= BEST_BATCH {
            self.commit_bests(None)?;
        }
        Ok(())
    }

    pub(super) fn bests(&mut self, records: &Path) -> rusqlite::Result<()> {
        if self.owner.catch_up.swap(false, Ordering::AcqRel) && db::request(&self.conn).is_err() {
            self.owner.catch_up.store(true, Ordering::Release);
        }
        let held = self.owner.catch_up.load(Ordering::Acquire);
        let (requested, completed) = db::progress(&self.conn)?;
        if requested > completed || held {
            self.count_bests(|r| {
                r.running = true;
                r.catch_up = true;
            });
            let ended = self.catch_up(records, requested);
            self.count_bests(|r| r.running = false);
            return ended;
        }
        if self.read.is_empty() {
            return Ok(());
        }
        let paths = waiting(&self.conn, &self.read)?;
        if paths.is_empty() {
            return Ok(());
        }
        self.count_bests(|r| r.running = true);
        let ended = self.retry(records, paths);
        self.count_bests(|r| r.running = false);
        ended
    }

    fn retry(&mut self, records: &Path, paths: Vec<String>) -> rusqlite::Result<()> {
        let mut chart = None;
        for rel in paths {
            self.count_bests(|r| r.retried += 1);
            let path = records.join(&rel);
            if let Flow::Stop = self.record(&path, rel, &mut chart)? {
                return self.commit_bests(None);
            }
        }
        self.commit_bests(None)
    }

    fn catch_up(&mut self, records: &Path, requested: i64) -> rusqlite::Result<()> {
        let mut complete = true;
        let top = match fs::read_dir(records) {
            Ok(top) => Some(top),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(_) => {
                complete = false;
                None
            }
        };
        for entry in top.into_iter().flatten() {
            let Ok(entry) = entry else {
                complete = false;
                break;
            };
            let folder = entry.path();
            if let Flow::Stop = self.step()? {
                return self.commit_bests(None);
            }
            #[cfg(test)]
            self.options.test.bests(super::tests::Step::List(&folder));
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {}
                Ok(_) => continue,
                Err(_) => {
                    complete = false;
                    continue;
                }
            }
            let (files, listed) = record_files(&folder, &self.options);
            complete &= listed;
            let Some(folder_name) = folder.file_name().and_then(|n| n.to_str()) else {
                for _ in &files {
                    self.count_bests(|r| r.refused.count(Refusal::Unreadable));
                }
                continue;
            };
            let folder_name = folder_name.to_owned();
            let mut chart = None;
            for file in files {
                let Some(name) = file.file_name().and_then(|n| n.to_str()) else {
                    self.count_bests(|r| r.refused.count(Refusal::Unreadable));
                    continue;
                };
                let rel = format!("{folder_name}/{name}");
                if let Flow::Stop = self.record(&file, rel, &mut chart)? {
                    return self.commit_bests(None);
                }
            }
        }
        self.count_bests(|r| r.enumeration_complete = complete);
        self.commit_bests(complete.then_some(requested))
    }

    fn step(&mut self) -> rusqlite::Result<Flow> {
        Ok(if self.checkpoint()? {
            Flow::Go
        } else {
            Flow::Stop
        })
    }

    fn record(
        &mut self,
        path: &Path,
        rel: String,
        chart: &mut Option<ChartFile>,
    ) -> rusqlite::Result<Flow> {
        if let Flow::Stop = self.step()? {
            return Ok(Flow::Stop);
        }
        let meta = match fs::metadata(path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => return self.refuse(rel, (0, 0), Refusal::Unreadable, None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return self.refuse(rel, (0, 0), Refusal::Missing, None);
            }
            Err(_) => return self.refuse(rel, (0, 0), Refusal::Unreadable, None),
        };
        let (size, mtime) = stamp(&meta);
        if counted_unchanged(&self.conn, &rel, size, mtime)? {
            self.count_bests(|r| r.skipped_unchanged += 1);
            return Ok(Flow::Go);
        }
        if refused_unchanged(&self.conn, &rel, size, mtime)? {
            self.count_bests(|r| r.skipped_refused += 1);
            return Ok(Flow::Go);
        }
        let decoded = match read_capped(path, DecodeLimits::STANDARD.max_compressed) {
            Ok(bytes) => guarded(|| {
                #[cfg(test)]
                self.options.test.bests(super::tests::Step::Decode(path));
                let record =
                    replay::decode(&bytes, &DecodeLimits::STANDARD).map_err(|_| Refusal::Decode)?;
                let id = PlayId::of(rel.clone(), &record, size, mtime);
                Ok((record, id))
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Refusal::Missing),
            Err(_) => Err(Refusal::Unreadable),
        };
        let (record, id) = match decoded {
            Ok(decoded) => decoded,
            Err(reason) => return self.refuse(rel, (size, mtime), reason, None),
        };
        if is_counted(&self.conn, &id.path, &id.body_sha256)? {
            self.count_bests(|r| r.already += 1);
            self.push_item(Item::Restamp(id))?;
            return Ok(Flow::Go);
        }
        match self.verify(path, &record, id, chart)? {
            Outcome::Stop => Ok(Flow::Stop),
            Outcome::Counted(c) => {
                self.push_item(Item::Counted(c))?;
                Ok(Flow::Go)
            }
            Outcome::Refused(reason) => {
                let waits = matches!(
                    reason,
                    Refusal::ChartNotInLibrary | Refusal::ChartUnreadable
                )
                .then_some(record.chart.identity.sha256);
                self.refuse(rel, (size, mtime), reason, waits)
            }
        }
    }

    fn refuse(
        &mut self,
        path: String,
        (size, mtime_ns): (i64, i64),
        reason: Refusal,
        waits_for: Option<[u8; 32]>,
    ) -> rusqlite::Result<Flow> {
        self.count_bests(|r| r.refused.count(reason));
        if reason.terminal() || waits_for.is_some() {
            self.push_item(Item::Refused {
                path,
                size,
                mtime_ns,
                reason,
                waits_for,
            })?;
        }
        Ok(Flow::Go)
    }

    fn verify(
        &mut self,
        path: &Path,
        record: &PlayRecord,
        id: PlayId,
        chart: &mut Option<ChartFile>,
    ) -> rusqlite::Result<Outcome> {
        macro_rules! step {
            () => {
                if let Flow::Stop = self.step()? {
                    return Ok(Outcome::Stop);
                }
            };
        }
        macro_rules! or_refuse {
            ($e:expr) => {
                match $e {
                    Ok(v) => v,
                    Err(reason) => return Ok(Outcome::Refused(reason)),
                }
            };
        }
        step!();
        let preset = or_refuse!(guarded(|| {
            verify::check_record(record).map_err(|e| Refusal::of(&e))
        }));
        step!();
        let sha = record.chart.identity.sha256;
        if chart.as_ref().is_none_or(|c| c.sha256 != sha) {
            let file = match chart_path(&self.conn, &sha)? {
                None => Err(Refusal::ChartNotInLibrary),
                Some(p) => {
                    let p = PathBuf::from(p);
                    let cap = Limits::default().max_file_bytes;
                    match read_capped(&p, cap) {
                        Ok(bytes) if bytes.len() <= cap => Ok((p, bytes)),
                        _ => Err(Refusal::ChartUnreadable),
                    }
                }
            };
            *chart = Some(ChartFile { sha256: sha, file });
        }
        let (chart_file, bytes) = match chart.as_ref().map(|c| &c.file) {
            Some(Ok((p, bytes))) => (p.clone(), bytes),
            Some(Err(reason)) => return Ok(Outcome::Refused(*reason)),
            None => return Ok(Outcome::Refused(Refusal::ChartUnreadable)),
        };
        step!();
        #[cfg(test)]
        self.options.test.bests(super::tests::Step::Load(path));
        #[cfg(not(test))]
        let _ = path;
        let dir = chart_file.parent().unwrap_or_else(|| Path::new("."));
        let verify::RecordedChart {
            chart: loaded,
            assisted,
        } = or_refuse!(guarded(|| {
            verify::load_recorded(record, bytes, dir).map_err(|e| Refusal::of(&e))
        }));
        step!();
        let budget = self.options.rebuild_memory.unwrap_or(REBUILD_MEMORY);
        or_refuse!(guarded(|| {
            verify::admit(record, &loaded, &preset, budget).map_err(|e| Refusal::of(&e))
        }));
        step!();
        #[cfg(test)]
        self.options.test.bests(super::tests::Step::Evaluate(path));
        let contribution = or_refuse!(guarded(|| {
            let re = verify::evaluate_record(record, &loaded, None).map_err(|e| Refusal::of(&e))?;
            let verified = Verified {
                completed: re.evaluation.completed,
                assisted,
            };
            Ok(Contribution::of(
                id,
                record,
                &verified,
                &re.evaluation,
                &loaded,
                &preset,
            ))
        }));
        Ok(Outcome::Counted(Box::new(contribution)))
    }
}

fn record_files(folder: &Path, options: &super::ScanOptions) -> (Vec<PathBuf>, bool) {
    #[cfg(test)]
    if options.test.fault(folder) == Some(super::tests::Fault::Listing) {
        return (Vec::new(), false);
    }
    #[cfg(not(test))]
    let _ = options;
    let Ok(entries) = fs::read_dir(folder) else {
        return (Vec::new(), false);
    };
    let mut files = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            return (files, false);
        };
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "tprl") {
            files.push(path);
        }
    }
    files.sort();
    (files, true)
}

#[cfg(test)]
mod tests;
