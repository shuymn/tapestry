use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use bms_parser::{Header, Limits, read_scanned};
use md5::Md5;
use rusqlite::Connection;
use sha2::{Digest as _, Sha256};

use crate::db::{self, Prepared, Row};
use crate::{Owner, ScanLease};

pub use rebuild::{BEST_BATCH, BestsReport, REBUILD_MEMORY, Refusal, Refusals};

mod rebuild;

pub const BATCH: usize = 256;
pub const HEADER_FIELD_BYTES: usize = 1024;

pub type ThreadStart = Arc<dyn Fn() + Send + Sync>;

pub type PassStart = Arc<dyn Fn() -> Box<dyn PassGuard> + Send + Sync>;

pub trait PassGuard {
    fn paused(&mut self);
    fn resumed(&mut self);
}

#[derive(Clone, Default)]
pub struct ScanOptions {
    pub on_thread_start: Option<ThreadStart>,
    pub on_pass: Option<PassStart>,
    pub records: Option<PathBuf>,
    pub rebuild_memory: Option<usize>,
    #[cfg(test)]
    pub(crate) test: tests::Hooks,
}

impl fmt::Debug for ScanOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScanOptions")
            .field("on_thread_start", &self.on_thread_start.is_some())
            .field("on_pass", &self.on_pass.is_some())
            .field("records", &self.records)
            .field("rebuild_memory", &self.rebuild_memory)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub found: u64,
    pub unchanged: u64,
    pub read: u64,
    pub skipped: u64,
    pub removed: u64,
    pub roots_written: u64,
    pub bests: BestsReport,
}

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error("the library scan cannot write the database")]
    Database(#[source] rusqlite::Error),
    #[error("the library scan stopped unexpectedly")]
    Panicked,
}

#[derive(Debug, Default)]
struct State {
    pause: bool,
    pause_gen: u64,
    acked_gen: u64,
    shutdown: bool,
    finished: bool,
    report: ScanReport,
    error: Option<ScanError>,
}

impl State {
    fn request_pause(&mut self) {
        self.pause = true;
        self.pause_gen += 1;
    }

    fn release(&mut self) {
        self.pause = false;
    }

    fn paused(&self) -> bool {
        (self.pause && self.acked_gen == self.pause_gen) || self.finished
    }
}

#[derive(Debug, Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.lock());
        self.changed.notify_all();
    }
}

struct Ending {
    shared: Arc<Shared>,
    lease: Option<ScanLease>,
}

impl Drop for Ending {
    fn drop(&mut self) {
        drop(self.lease.take());
        let panicked = thread::panicking();
        self.shared.update(|state| {
            if panicked && state.error.is_none() {
                state.error = Some(ScanError::Panicked);
            }
            state.finished = true;
        });
    }
}

pub struct Scan {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for Scan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scan")
            .field("state", &*self.shared.lock())
            .finish_non_exhaustive()
    }
}

pub fn start(
    conn: Connection,
    roots: Vec<PathBuf>,
    options: ScanOptions,
    lease: ScanLease,
) -> io::Result<Scan> {
    let shared = Arc::new(Shared::default());
    let owner = Arc::clone(&lease.0);
    let ending = Ending {
        shared: Arc::clone(&shared),
        lease: Some(lease),
    };
    #[cfg(test)]
    if options.test.refuse_spawn {
        return Err(io::Error::other("the scan thread cannot start (test)"));
    }
    let thread = thread::Builder::new()
        .name("library-scan".to_owned())
        .spawn(move || {
            let (ending, conn, roots, options) = (ending, conn, roots, options);
            if let Some(hook) = &options.on_thread_start {
                hook();
            }
            let guard = options.on_pass.as_ref().map(|start| start());
            let result = Scanner::new(&ending.shared, conn, options, owner, guard).run(&roots);
            if let Err(e) = result {
                ending
                    .shared
                    .update(|state| state.error = Some(ScanError::Database(e)));
            }
        })?;
    Ok(Scan {
        shared,
        thread: Some(thread),
    })
}

impl Scan {
    pub fn request_pause(&self) {
        self.shared.update(State::request_pause);
    }

    #[must_use]
    pub fn wait_paused(&self, timeout: Duration) -> bool {
        self.wait_for(timeout, State::paused)
    }

    pub fn release(&self) {
        self.shared.update(State::release);
    }

    #[must_use]
    pub fn wait_finished(&self, timeout: Duration) -> bool {
        self.wait_for(timeout, |state| state.finished)
    }

    #[must_use]
    pub fn report(&self) -> ScanReport {
        self.shared.lock().report
    }

    pub fn finish(mut self) -> Result<ScanReport, ScanError> {
        self.release();
        let panicked = self.join();
        let mut state = self.shared.lock();
        match state.error.take() {
            Some(e) => Err(e),
            None if panicked => Err(ScanError::Panicked),
            None => Ok(state.report),
        }
    }

    fn wait_for(&self, timeout: Duration, done: impl Fn(&State) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.lock();
        loop {
            if done(&state) {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub fn stop_within(mut self, timeout: Duration) -> bool {
        self.shared.update(|state| state.shutdown = true);
        let finished = self.wait_finished(timeout);
        // Detached either way: once the scan's work is done, the thread's
        // thread-local destructors may still block.
        drop(self.thread.take());
        finished
    }

    fn join(&mut self) -> bool {
        self.thread.take().is_some_and(|t| t.join().is_err())
    }
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.shared.update(|state| state.shutdown = true);
        self.join();
    }
}

fn is_chart(path: &Path) -> bool {
    path.extension().and_then(OsStr::to_str).is_some_and(|ext| {
        ["bms", "bme", "bml"]
            .iter()
            .any(|c| ext.eq_ignore_ascii_case(c))
    })
}

fn mtime_ns(time: SystemTime) -> i64 {
    match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_nanos()).unwrap_or(i64::MAX),
        Err(before) => i64::try_from(before.duration().as_nanos()).map_or(i64::MIN, |ns| -ns),
    }
}

pub fn stamp(meta: &Metadata) -> (i64, i64) {
    (
        i64::try_from(meta.len()).unwrap_or(i64::MAX),
        meta.modified().map_or(0, mtime_ns),
    )
}

#[derive(Debug, Default)]
struct Listing {
    folders: Vec<PathBuf>,
    charts: Vec<(PathBuf, i64, i64)>,
    unread: Vec<PathBuf>,
    unread_charts: u64,
    complete: bool,
}

fn list(dir: &Path, options: &ScanOptions) -> Listing {
    let mut listing = Listing::default();
    let Ok(entries) = fs::read_dir(dir) else {
        return listing;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return listing;
        };
        let path = entry.path();
        let kind = entry.file_type().ok();
        #[cfg(test)]
        let kind = match options.test.fault(&path) {
            Some(tests::Fault::Listing) => return listing,
            Some(tests::Fault::Metadata) => None,
            None => kind,
        };
        #[cfg(not(test))]
        let _ = options;
        match kind {
            Some(kind) if kind.is_dir() => listing.folders.push(path),
            Some(_) if !is_chart(&path) => {}
            Some(_) => match fs::metadata(&path) {
                Ok(meta) if meta.is_file() => {
                    let (size, mtime) = stamp(&meta);
                    listing.charts.push((path, size, mtime));
                }
                Ok(_) => {}
                Err(_) => {
                    listing.unread_charts += 1;
                    listing.unread.push(path);
                }
            },
            None => {
                listing.unread_charts += u64::from(is_chart(&path));
                listing.unread.push(path);
            }
        }
    }
    listing.complete = true;
    listing
}

fn cap(value: &mut Option<String>) {
    if let Some(text) = value
        && text.len() > HEADER_FIELD_BYTES
    {
        let end = text.floor_char_boundary(HEADER_FIELD_BYTES);
        *text = text[..end].to_owned();
    }
}

fn main_tempo<E>(
    summary: &Result<bms_model::ChartSummary, E>,
    main: Option<Option<bms_model::Tempo>>,
) -> Option<bms_model::Tempo> {
    let summary = summary.as_ref().ok()?;
    main.map(|m| m.unwrap_or(summary.tempo_start))
}

fn read_chart(root: i64, path: String, limits: &Limits, options: &ScanOptions) -> Option<Row> {
    let mut file = File::open(&path).ok()?;
    let before = stamp(&file.metadata().ok()?);
    let cap_bytes = u64::try_from(limits.max_file_bytes).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    (&mut file)
        .take(cap_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    #[cfg(test)]
    options.test.after_read(Path::new(&path));
    #[cfg(not(test))]
    let _ = options;
    if stamp(&file.metadata().ok()?) != before {
        return None;
    }
    let scanned = read_scanned(&bytes, limits).ok()?;
    let bms_parser::Listing {
        mut header,
        mode,
        random,
        bga,
    } = scanned.listing;
    let Header {
        title,
        subtitle,
        artist,
        subartist,
        genre,
        playlevel,
        difficulty,
        bpm,
    } = &mut header;
    for field in [
        title, subtitle, artist, subartist, genre, playlevel, difficulty, bpm,
    ] {
        cap(field);
    }
    Some(Row {
        root,
        path,
        size: before.0,
        mtime_ns: before.1,
        sha256: Sha256::digest(&bytes).into(),
        md5: Md5::digest(&bytes).into(),
        header,
        mode,
        random,
        ln_mode: scanned.ln_mode,
        bga,
        rank: scanned.summary.is_ok().then(|| {
            rules::HeaderPolicy::DefExRankFirst
                .read(&scanned.judgment_headers)
                .rank
        }),
        tempo_main: main_tempo(&scanned.summary, scanned.main),
        facts: scanned.facts,
        summary: scanned.summary.ok(),
        images: scanned.labels.as_ref().map(crate::ChartNames::of),
        info: scanned
            .profile
            .as_ref()
            .map(|p| crate::ChartInfoView::of(p, &scanned.judgment_headers, scanned.main)),
        profile: scanned
            .profile
            .as_ref()
            .and_then(|p| crate::stored_profile::encode(p, scanned.main)),
    })
}

struct Scanner<'a> {
    shared: &'a Shared,
    conn: Connection,
    options: ScanOptions,
    limits: Limits,
    known: HashMap<String, (i64, i64)>,
    seen: HashSet<String>,
    kept: Vec<PathBuf>,
    upserts: Vec<Row>,
    removals: Vec<String>,
    owner: Arc<Owner>,
    read: HashSet<[u8; 32]>,
    items: Vec<rebuild::Item>,
    guard: Option<Box<dyn PassGuard>>,
    released: bool,
}

impl<'a> Scanner<'a> {
    fn new(
        shared: &'a Shared,
        conn: Connection,
        options: ScanOptions,
        owner: Arc<Owner>,
        guard: Option<Box<dyn PassGuard>>,
    ) -> Self {
        Self {
            shared,
            conn,
            options,
            limits: Limits::default(),
            known: HashMap::new(),
            seen: HashSet::new(),
            kept: Vec::new(),
            upserts: Vec::new(),
            removals: Vec::new(),
            owner,
            read: HashSet::new(),
            items: Vec::new(),
            guard,
            released: false,
        }
    }

    fn count(&self, f: impl FnOnce(&mut ScanReport)) {
        self.shared.update(|state| f(&mut state.report));
    }

    fn push(&mut self, item: Result<Row, String>) -> rusqlite::Result<()> {
        match item {
            Ok(row) => self.upserts.push(row),
            Err(path) => self.removals.push(path),
        }
        if self.upserts.len() + self.removals.len() >= BATCH {
            self.commit()?;
        }
        Ok(())
    }

    fn commit(&mut self) -> rusqlite::Result<()> {
        self.commit_charts()?;
        self.commit_bests(None)
    }

    fn commit_charts(&mut self) -> rusqlite::Result<()> {
        if self.upserts.is_empty() && self.removals.is_empty() {
            return Ok(());
        }
        #[cfg(test)]
        self.options
            .test
            .before_commit(self.upserts.len() + self.removals.len());
        let removed = db::commit(&mut self.conn, &self.upserts, &self.removals)?;
        self.upserts.clear();
        self.removals.clear();
        self.count(|report| report.removed += removed);
        Ok(())
    }

    fn checkpoint(&mut self) -> rusqlite::Result<bool> {
        {
            let state = self.shared.lock();
            if state.shutdown {
                return Ok(false);
            }
            if !state.pause {
                return Ok(true);
            }
        }
        self.commit()?;
        let mut state = self.shared.lock();
        loop {
            if state.shutdown {
                return Ok(false);
            }
            if !state.pause {
                if !self.released {
                    return Ok(true);
                }
                drop(state);
                if let Some(guard) = &mut self.guard {
                    guard.resumed();
                }
                self.released = false;
                state = self.shared.lock();
                continue;
            }
            if state.acked_gen != state.pause_gen {
                if !self.released {
                    drop(state);
                    if let Some(guard) = &mut self.guard {
                        guard.paused();
                    }
                    self.released = true;
                    state = self.shared.lock();
                    continue;
                }
                state.acked_gen = state.pause_gen;
                self.shared.changed.notify_all();
            }
            state = self
                .shared
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn listed(
        &mut self,
        root: i64,
        folder: PathBuf,
        listing: Listing,
        folders: &mut Vec<(i64, PathBuf)>,
    ) -> Vec<String> {
        let mut changed = Vec::new();
        let mut found = 0;
        let mut unchanged = 0;
        let mut skipped = listing.unread_charts;
        for (path, size, mtime) in listing.charts {
            let Some(path) = path.to_str().map(str::to_owned) else {
                skipped += 1;
                continue;
            };
            if !self.seen.insert(path.clone()) {
                continue;
            }
            found += 1;
            if self.known.remove(&path) == Some((size, mtime)) {
                unchanged += 1;
            } else {
                changed.push(path);
            }
        }
        folders.extend(listing.folders.into_iter().map(|f| (root, f)));
        self.kept.extend(listing.unread);
        if !listing.complete {
            self.kept.push(folder);
        }
        self.count(|report| {
            report.found += found;
            report.unchanged += unchanged;
            report.skipped += skipped;
        });
        changed
    }

    fn run(mut self, roots: &[PathBuf]) -> rusqlite::Result<()> {
        let ended = self.pass(roots);
        if ended.is_err() && self.options.records.is_some() && !self.read.is_empty() {
            let _ = self.owner.request(&self.conn);
        }
        ended
    }

    fn pass(&mut self, roots: &[PathBuf]) -> rusqlite::Result<()> {
        let Prepared {
            roots,
            known,
            removed,
            roots_written,
        } = db::prepare(&mut self.conn, roots)?;
        self.count(|report| {
            report.removed += removed;
            report.roots_written += roots_written;
        });
        self.known = known;
        let mut folders: Vec<(i64, PathBuf)> = roots.into_iter().rev().collect();
        while let Some((root, folder)) = folders.pop() {
            if !self.checkpoint()? {
                return self.commit();
            }
            let listing = list(&folder, &self.options);
            for path in self.listed(root, folder, listing, &mut folders) {
                if !self.checkpoint()? {
                    return self.commit();
                }
                #[cfg(test)]
                self.options.test.in_hand(Path::new(&path));
                match read_chart(root, path, &self.limits, &self.options) {
                    Some(row) => {
                        self.count(|report| report.read += 1);
                        self.read.insert(row.sha256);
                        self.push(Ok(row))?;
                    }
                    None => self.count(|report| report.skipped += 1),
                }
            }
        }
        let kept = std::mem::take(&mut self.kept);
        let gone: Vec<String> = std::mem::take(&mut self.known)
            .into_keys()
            .filter(|path| !kept.iter().any(|dir| Path::new(path).starts_with(dir)))
            .collect();
        for path in gone {
            if !self.checkpoint()? {
                return self.commit();
            }
            self.push(Err(path))?;
        }
        self.commit()?;
        if let Some(records) = self.options.records.clone() {
            self.bests(&records)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
