use std::collections::VecDeque;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use game::coord::{
    Class, Coordinator, JobKey, JobKind, Outcome, OwnedJob, Owner, Scope, Settled, Spawner,
};
use skin_model::ImageFacts;
use skin_model::chart_image::{
    self, Absent, ChartDir, ChartImage, ChartTable, FileIdentity, Fitted, Read,
};

mod pool;

#[cfg(test)]
pub(crate) use pool::{EntryState, SlotState};

#[cfg(test)]
pub static HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub static FS_READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub use crate::chart_currency::{ChartNow, PublicationKey, PublishedTo};

const _: () = assert!(library::IMAGE_NAME_BYTES == skin_model::MAX_PATH_BYTES);

#[cfg(test)]
pub static HOLD_HARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub static HOLD_ROW_HARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub static HELD_ROW_HARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub static HELD_HARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub static PANIC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub static CHECK_HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub static CHECK_HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub static CHECK_PANIC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub static DERIVE_FAIL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static COUNTS: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(test)]
fn count([decodes, derives]: [u64; 2]) {
    COUNTS.with(|c| {
        let (d, f) = c.get();
        c.set((d + decodes, f + derives));
    });
}

pub type Published = Result<ChartTable, render::ChartOutcome>;

static SET_IDS: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
pub struct ChartImages {
    reads: [Arc<Read>; 3],
    id: u64,
}

pub type Sources = ChartImages;

impl ChartImages {
    fn of(reads: [Arc<Read>; 3]) -> Self {
        Self {
            reads,
            id: SET_IDS.fetch_add(1, Ordering::Relaxed),
        }
    }

    #[must_use]
    pub fn absent(why: &Absent) -> Self {
        let read = || {
            Arc::new(Read {
                binding: chart_image::Binding::NoHeader,
                image: Err(why.clone()),
            })
        };
        Self::of([read(), read(), read()])
    }

    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    #[must_use]
    pub fn fitted(&self) -> [Option<&Fitted>; 3] {
        self.reads.each_ref().map(|r| r.image.as_ref().ok())
    }

    #[must_use]
    pub fn read(&self, which: ChartImage) -> &Read {
        let [stage, back, banner] = &self.reads;
        match which {
            ChartImage::Stage => stage,
            ChartImage::Back => back,
            ChartImage::Banner => banner,
        }
    }

    #[must_use]
    pub fn facts(&self) -> ImageFacts {
        ImageFacts {
            stage: self.read(ChartImage::Stage).image.is_ok(),
            back: self.read(ChartImage::Back).image.is_ok(),
        }
    }

    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.fitted()
            .iter()
            .flatten()
            .flat_map(|f| f.levels().iter())
            .map(|l| u64::try_from(l.len()).unwrap_or(u64::MAX))
            .fold(0, u64::saturating_add)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Want {
    pub dir: PathBuf,
    pub names: [String; 3],
    pub play: Option<u32>,
    pub result: Option<u32>,
}

impl Want {
    fn same_files(&self, other: &Self) -> bool {
        self.dir == other.dir && self.names == other.names
    }
}

#[must_use]
pub fn read_sources(want: &Want, prior: Option<&Sources>, cancel: &dyn Fn() -> bool) -> Sources {
    let dir = match ChartDir::new(&want.dir) {
        Ok(dir) => dir,
        Err(e) => {
            return ChartImages::absent(&Absent::Unresolved(chart_image::Unresolved::Io(e.kind())));
        }
    };
    #[cfg(test)]
    hold(cancel);
    let identity: chart_image::Identity<'_> = &file_identity;
    let reads = ChartImage::ALL.map(|which| {
        let name = want.names.get(which.index()).map_or("", String::as_str);
        let now = chart_image::resolve(&dir, name, &[], identity);
        if let Some(prior) = prior {
            let kept = prior.read(which);
            if now.same_as(&kept.binding) && reusable(kept) {
                return Arc::clone(&prior.reads[which.index()]);
            }
        }
        match now {
            chart_image::Binding::Resolved { .. } => {
                #[cfg(test)]
                count([1, 0]);
                Arc::new(chart_image::read_source(&dir, name, &[], cancel, identity))
            }
            binding => absent_read(binding),
        }
    });
    ChartImages::of(reads)
}

fn absent_read(binding: chart_image::Binding) -> Arc<Read> {
    let image = Err(match &binding {
        chart_image::Binding::Unresolved { why, .. } => Absent::Unresolved(*why),
        _ => Absent::NoHeader,
    });
    Arc::new(Read { binding, image })
}

fn reusable(read: &Read) -> bool {
    !matches!(read.image, Err(Absent::Cancelled | Absent::Failed))
}

fn fit_reusable(fit: &Read, source: &Read) -> bool {
    fit.image.is_ok() || (source.image.is_err() && reusable(fit))
}

impl ChartImages {
    #[must_use]
    pub fn reusable_from(&self, sources: &Sources) -> bool {
        ChartImage::ALL
            .into_iter()
            .all(|w| fit_reusable(self.read(w), sources.read(w)))
    }
}

#[derive(Debug)]
struct Half {
    side: u32,
    generation: u64,
    from: Arc<Sources>,
    fits: Arc<ChartImages>,
}

fn derive_half(
    sources: &Sources,
    side: u32,
    prior: Option<&Half>,
    other: Option<&ChartImages>,
    cancel: &dyn Fn() -> bool,
) -> ChartImages {
    let reads = ChartImage::ALL.map(|which| {
        let i = which.index();
        let source = &sources.reads[i];
        if let Some(p) = prior
            && p.side == side
            && Arc::ptr_eq(&p.from.reads[i], source)
            && fit_reusable(&p.fits.reads[i], source)
        {
            return Arc::clone(&p.fits.reads[i]);
        }
        let Some((_, slot)) = which.slot(side) else {
            return Arc::new(Read {
                binding: chart_image::Binding::NoHeader,
                image: Err(Absent::NoHeader),
            });
        };
        let Ok(image) = &source.image else {
            return Arc::clone(source);
        };
        if let Some(o) = other
            && fit_reusable(o.read(which), source)
            && o.read(which)
                .image
                .as_ref()
                .is_ok_and(|f| slot.derives_as(f))
            && fitted_from(o.read(which), source)
        {
            return Arc::clone(&o.reads[i]);
        }
        #[cfg(test)]
        count([0, 1]);
        Arc::new(Read {
            binding: source.binding.clone(),
            image: chart_image::derive(image, slot, cancel),
        })
    });
    ChartImages::of(reads)
}

#[must_use]
pub fn derive_set(sources: &Sources, side: u32, cancel: &dyn Fn() -> bool) -> Option<ChartImages> {
    Some(derive_half(sources, side, None, None, cancel)).filter(|d| d.reusable_from(sources))
}

fn fitted_from(fit: &Read, source: &Read) -> bool {
    fit.binding == source.binding
        && match (&fit.image, &source.image) {
            (Ok(a), Ok(b)) => a.native() == b.native(),
            _ => false,
        }
}

#[must_use]
pub fn file_information(
    file: &File,
) -> Option<windows::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is the open file's for the call's duration, and
    // `info` is a valid out-parameter of the call's type.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &raw mut info) }.ok()?;
    Some(info)
}

#[must_use]
pub fn file_identity(file: &File) -> Option<FileIdentity> {
    let info = file_information(file)?;
    Some(FileIdentity(
        (u128::from(info.dwVolumeSerialNumber) << 64)
            | (u128::from(info.nFileIndexHigh) << 32)
            | u128::from(info.nFileIndexLow),
    ))
}

pub const STOP_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub struct Ack {
    pub key: PublicationKey,
    pub answer: Published,
}

struct Publication {
    generation: u64,
    request: Option<u64>,
    set: Option<Arc<ChartImages>>,
    rx: Option<mpsc::Receiver<Ack>>,
    ack: Option<Ack>,
    by_job: bool,
    unsent: bool,
    gone: bool,
}

impl Publication {
    const fn sent(
        generation: u64,
        request: Option<u64>,
        set: Option<Arc<ChartImages>>,
        rx: mpsc::Receiver<Ack>,
        by_job: bool,
    ) -> Self {
        Self {
            generation,
            request,
            set,
            rx: Some(rx),
            ack: None,
            by_job,
            unsent: false,
            gone: false,
        }
    }

    fn awaits_job(&self, generation: u64) -> bool {
        self.by_job && self.generation == generation && self.set.is_none()
    }

    fn job_ended(&mut self, sent: Option<&Arc<ChartImages>>) {
        match sent {
            Some(set) => self.set = Some(Arc::clone(set)),
            None => self.unsent = true,
        }
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else {
            return;
        };
        match rx.try_recv() {
            Ok(ack) => {
                match &ack.answer {
                    Ok(t) => log::info!(
                        "chart images: published (stage file {}, back image {})",
                        t.present(ChartImage::Stage),
                        t.present(ChartImage::Back)
                    ),
                    Err(o) => log::info!("chart images: not published: {o:?}"),
                }
                self.ack = Some(ack);
                self.rx = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                if self.by_job {
                    self.unsent = true;
                } else {
                    self.gone = true;
                }
            }
        }
    }

    const fn pending(&self) -> bool {
        self.rx.is_some()
    }
}

#[derive(Debug, PartialEq)]
pub enum Publish {
    Waiting,
    Answered(Published),
    Expired,
}

const GONE: Published = Err(render::ChartOutcome::Unavailable);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorId {
    pub dir: PathBuf,
    pub names: [library::Name; 2],
}

#[must_use]
#[derive(Debug)]
pub struct CursorRequest {
    id: CursorId,
    neighbours: Vec<CursorId>,
    cursor_generation: u64,
    subscriber: game::coord::Subscriber,
}

pub const FILL_REACH: usize = 16;

#[derive(Debug)]
struct Fill {
    cursor_generation: u64,
    rows: VecDeque<CursorId>,
}

fn binding_now(
    dir: &Result<ChartDir, std::io::Error>,
    name: &library::Name,
    identity: chart_image::Identity<'_>,
) -> chart_image::Binding {
    match (dir, name) {
        (_, library::Name::None) => chart_image::Binding::NoHeader,
        (_, library::Name::Overlong) => chart_image::Binding::Unresolved {
            name: String::new(),
            why: chart_image::Unresolved::Overlong,
        },
        (Err(e), library::Name::Named(_)) => chart_image::Binding::Unresolved {
            name: String::new(),
            why: chart_image::Unresolved::Io(e.kind()),
        },
        (Ok(dir), library::Name::Named(name)) => chart_image::resolve(dir, name, &[], identity),
    }
}

fn derive_into(
    source: &Read,
    cell: Option<(chart_image::Slot, bool)>,
    cancel: &dyn Fn() -> bool,
) -> Read {
    let image = match (&source.image, cell) {
        (Ok(image), Some((cell, fills))) => {
            #[cfg(test)]
            count([0, 1]);
            #[cfg(test)]
            let refused = DERIVE_FAIL.swap(false, std::sync::atomic::Ordering::AcqRel);
            #[cfg(not(test))]
            let refused = false;
            let fit = if refused {
                Err(Absent::Decode)
            } else if fills {
                chart_image::derive_filling(image, cell, cancel)
            } else {
                chart_image::derive(image, cell, cancel)
            };
            fit.map_err(|why| match why {
                Absent::Cancelled => Absent::Cancelled,
                _ => Absent::Failed,
            })
        }
        (Ok(_), None) => Err(Absent::NoHeader),
        (Err(why), _) => Err(why.clone()),
    };
    Read {
        binding: source.binding.clone(),
        image,
    }
}

#[cfg(all(test, feature = "dev-tools"))]
#[must_use]
pub fn derive_cells(
    sources: &Sources,
    cells: chart_image::ChartCells,
    cancel: &dyn Fn() -> bool,
) -> Option<ChartImages> {
    let reads = ChartImage::ALL.map(|which| {
        if which == ChartImage::Back {
            return absent_read(chart_image::Binding::NoHeader);
        }
        Arc::new(derive_into(sources.read(which), cells.of(which), cancel))
    });
    Some(ChartImages::of(reads)).filter(|d| {
        [ChartImage::Stage, ChartImage::Banner]
            .into_iter()
            .all(|w| {
                fit_reusable(d.read(w), sources.read(w))
                    || matches!(d.read(w).image, Err(Absent::NoHeader))
            })
    })
}

fn read_row(
    id: &CursorId,
    cells: chart_image::ChartCells,
    cancel: &dyn Fn() -> bool,
) -> ChartImages {
    let cancelled = || {
        Arc::new(Read {
            binding: chart_image::Binding::NoHeader,
            image: Err(Absent::Cancelled),
        })
    };
    if cancel() {
        return ChartImages::of(ChartImage::ALL.map(|_| cancelled()));
    }
    #[cfg(test)]
    FS_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = ChartDir::new(&id.dir);
    #[cfg(test)]
    hold(cancel);
    #[cfg(test)]
    hold_row_hard();
    let identity: chart_image::Identity<'_> = &file_identity;
    let [stage, banner] = &id.names;
    let reads = ChartImage::ALL.map(|which| {
        let (name, cell) = match which {
            ChartImage::Stage => (stage, cells.of(which)),
            ChartImage::Banner => (banner, cells.of(which)),
            ChartImage::Back => return absent_read(chart_image::Binding::NoHeader),
        };
        if cancel() {
            return cancelled();
        }
        #[cfg(test)]
        FS_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let binding = binding_now(&dir, name, identity);
        let (Ok(dir), chart_image::Binding::Resolved { .. }, Some(_)) = (&dir, &binding, cell)
        else {
            return absent_read(binding);
        };
        let library::Name::Named(name) = name else {
            return absent_read(binding);
        };
        #[cfg(test)]
        count([1, 0]);
        let source = chart_image::read_source(dir, name, &[], cancel, identity);
        if cancel() {
            return Arc::new(Read {
                binding: source.binding,
                image: Err(Absent::Cancelled),
            });
        }
        Arc::new(derive_into(&source, cell, cancel))
    });
    ChartImages::of(reads)
}

fn unchanged(id: &CursorId, bindings: &[chart_image::Binding; 2]) -> bool {
    let dir = ChartDir::new(&id.dir);
    let identity: chart_image::Identity<'_> = &file_identity;
    let same = id
        .names
        .iter()
        .zip(bindings)
        .all(|(name, kept)| binding_now(&dir, name, identity).same_as(kept));
    #[cfg(test)]
    hold_check();
    #[cfg(test)]
    assert!(
        !CHECK_PANIC.swap(false, std::sync::atomic::Ordering::AcqRel),
        "a check's panic (tests)"
    );
    same
}

#[cfg(test)]
fn hold_check() {
    while CHECK_HOLD.load(std::sync::atomic::Ordering::Acquire) {
        CHECK_HELD.store(true, std::sync::atomic::Ordering::Release);
        std::thread::sleep(Duration::from_millis(1));
    }
    CHECK_HELD.store(false, std::sync::atomic::Ordering::Release);
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillGate {
    Begun = 1,
    Read = 2,
}

#[cfg(test)]
#[derive(Debug, Default)]
pub struct FillGates {
    pub shut: std::sync::atomic::AtomicBool,
    pub at: std::sync::atomic::AtomicU8,
    pub pass: std::sync::atomic::AtomicU32,
}

#[cfg(test)]
impl FillGates {
    fn wait(&self, at: FillGate) {
        use std::sync::atomic::Ordering::{AcqRel, Acquire, Release};
        if !self.shut.load(Acquire) {
            return;
        }
        self.at.store(at as u8, Release);
        while self.shut.load(Acquire)
            && self
                .pass
                .try_update(AcqRel, Acquire, |p| p.checked_sub(1))
                .is_err()
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.at.store(0, Release);
    }
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probed {
    pub row: CursorId,
    pub version: u64,
    pub epoch: Option<u64>,
    pub done: bool,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FillProbe {
    pub job: Option<Probed>,
    pub left_behind: Option<bool>,
    pub write: Option<Probed>,
    pub fill_epoch: u64,
    pub flags: [bool; 4],
    pub slots: Vec<SlotState>,
    pub asked: Option<CursorId>,
    pub fill_rows: Vec<CursorId>,
}

#[cfg(test)]
fn hold_row_hard() {
    while HOLD_ROW_HARD.load(std::sync::atomic::Ordering::Acquire) {
        HELD_ROW_HARD.store(true, std::sync::atomic::Ordering::Release);
        std::thread::sleep(Duration::from_millis(1));
    }
    HELD_ROW_HARD.store(false, std::sync::atomic::Ordering::Release);
}

#[cfg(test)]
fn hold(cancel: &dyn Fn() -> bool) {
    while HOLD.load(std::sync::atomic::Ordering::Acquire) && !cancel() {
        std::thread::sleep(Duration::from_millis(1));
    }
    while HOLD_HARD.load(std::sync::atomic::Ordering::Acquire) {
        HELD_HARD.store(true, std::sync::atomic::Ordering::Release);
        std::thread::sleep(Duration::from_millis(1));
    }
    HELD_HARD.store(false, std::sync::atomic::Ordering::Release);
}

#[derive(Debug)]
enum Output {
    Attempt(JobOut),
    Cursor {
        fits: Arc<ChartImages>,
        #[cfg(test)]
        counts: (u64, u64),
    },
}

#[derive(Clone, Debug)]
struct JobOut {
    sources: Arc<Sources>,
    fresh: bool,
    play: Option<Arc<ChartImages>>,
    result: Option<Arc<ChartImages>>,
    #[cfg(test)]
    counts: (u64, u64),
}

struct Job {
    target: Target,
    job: OwnedJob<Arc<Output>>,
}

#[derive(Debug)]
enum Target {
    Attempt {
        want: Want,
        generation: u64,
        fresh: bool,
        derive: [bool; 2],
    },
    Cursor {
        id: CursorId,
        cursor_generation: u64,
        generation: u64,
        slot: u16,
        version: u64,
        fill: Option<FillRead>,
    },
}

#[derive(Debug, Clone)]
struct FillRead {
    epoch: u64,
    mode: Arc<crate::page_jobs::JobMode>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Cursor,
    Fill { epoch: u64 },
}

pub const LEFT_BEHIND_BYTES: u64 = FIT_BYTES + chart_image::DECODE_LIMIT;

pub const FIT_BYTES: u64 = 67_718_480;

struct LeftBehind {
    job: OwnedJob<Arc<Output>>,
    mode: Arc<crate::page_jobs::JobMode>,
}

#[derive(Debug)]
struct PendingWrite {
    generation: u64,
    slot: u16,
    rest: u64,
    row: CursorId,
    version: u64,
    role: Role,
    fits: Arc<ChartImages>,
    rx: Option<mpsc::Receiver<Result<(), render::PoolWriteError>>>,
}

struct Check {
    row: CursorId,
    version: u64,
    generation: Option<u64>,
    covers: u64,
    job: OwnedJob<bool>,
}

#[derive(Debug)]
struct Sent {
    row: Option<CursorId>,
    version: Option<u64>,
    chart: crate::chart_currency::CursorChart,
}

fn failed_out(want: &Want, fresh: bool, [play, result]: [bool; 2]) -> JobOut {
    let absent = |side: Option<u32>, made: bool| {
        side.filter(|_| made)
            .map(|_| Arc::new(ChartImages::absent(&Absent::Failed)))
    };
    JobOut {
        sources: Arc::new(ChartImages::absent(&Absent::Failed)),
        fresh,
        play: absent(want.play, play),
        result: absent(want.result, result),
        #[cfg(test)]
        counts: (0, 0),
    }
}

type Starter = (
    Coordinator,
    Spawner,
    Option<crate::render_side::ChartPublisher>,
);

struct Core {
    want: Option<Want>,
    generation: Arc<AtomicU64>,
    job: Option<Job>,
    obsolete: Option<OwnedJob<Arc<Output>>>,
    left_behind: Option<LeftBehind>,
    fill_epoch: u64,
    cursor_generation: u64,
    cursor: Option<CursorRequest>,
    cursor_row: Option<CursorId>,
    asked: Option<CursorId>,
    fill: Option<Fill>,
    fill_mode: Arc<dyn crate::priority::ThreadMode>,
    fill_off: bool,
    entries: pool::Entries,
    pool_generation: u64,
    slots: Option<pool::Slots>,
    pool_read: bool,
    versions: u64,
    pending_write: Option<PendingWrite>,
    check: Option<Check>,
    check_queued: Option<(CursorId, u64)>,
    check_retried: bool,
    use_clock: u64,
    sent: Option<Sent>,
    entered: bool,
    rearm: bool,
    changed: bool,
    starter_cursor: bool,
    sources: Option<(Want, u64, Arc<Sources>)>,
    play: Option<Half>,
    result: Option<Half>,
    used: bool,
    publication: Option<Publication>,
    retiring: Option<Publication>,
    deadline: Option<(u64, Option<u64>, Instant)>,
    blocked: Option<Instant>,
    starter: Option<Starter>,
    ended: bool,
    begun: u64,
    #[cfg(test)]
    writes_sent: u64,
    #[cfg(test)]
    checks_begun: u64,
    #[cfg(test)]
    counts: (u64, u64),
    #[cfg(test)]
    settled: u64,
    #[cfg(test)]
    abandoned: u64,
    #[cfg(test)]
    evictions: Vec<(bool, u64)>,
    #[cfg(test)]
    gates: Arc<FillGates>,
    #[cfg(test)]
    epoch_control: bool,
}

#[derive(Clone)]
pub struct ChartImageWorker {
    core: Arc<Mutex<Core>>,
}

impl Default for ChartImageWorker {
    fn default() -> Self {
        Self::new(Arc::default())
    }
}

impl std::fmt::Debug for ChartImageWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let c = self.core();
        f.debug_struct("ChartImageWorker")
            .field("want", &c.want)
            .field("generation", &c.generation())
            .field("job", &c.job.as_ref().map(|j| &j.target))
            .field("obsolete", &c.obsolete.is_some())
            .field("left_behind", &c.left_behind.is_some())
            .field("cursor", &c.cursor)
            .field("cursor_row", &c.cursor_row)
            .field("fill", &c.fill)
            .field("fill_off", &c.fill_off)
            .field("entries", &c.entries.len())
            .field("pool_generation", &c.pool_generation)
            .field("pending_write", &c.pending_write)
            .field(
                "check",
                &c.check.as_ref().map(|k| (&k.row, k.version, k.covers)),
            )
            .field("check_queued", &c.check_queued)
            .field("sources", &c.sources.as_ref().map(|(w, g, _)| (w, g)))
            .field("retiring", &c.retiring.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct ResultImages {
    pub sources: Arc<Sources>,
    pub half: Option<Arc<ChartImages>>,
    pub side: Option<u32>,
}

impl ChartImageWorker {
    #[must_use]
    pub fn new(generation: Arc<AtomicU64>) -> Self {
        Self {
            core: Arc::new(Mutex::new(Core {
                want: None,
                generation,
                job: None,
                obsolete: None,
                left_behind: None,
                fill_epoch: 0,
                cursor_generation: 0,
                cursor: None,
                cursor_row: None,
                asked: None,
                fill: None,
                #[cfg(not(test))]
                fill_mode: Arc::new(crate::priority::Checked::SYSTEM),
                // Background mode can starve a fill read for seconds while a test run
                // keeps every core busy.
                #[cfg(test)]
                fill_mode: Arc::new(crate::priority::Checked::with(|_| Ok(()))),
                fill_off: false,
                entries: pool::Entries::default(),
                pool_generation: 0,
                slots: None,
                pool_read: false,
                versions: 0,
                pending_write: None,
                check: None,
                check_queued: None,
                check_retried: false,
                use_clock: 0,
                sent: None,
                entered: false,
                rearm: false,
                changed: false,
                starter_cursor: false,
                sources: None,
                play: None,
                result: None,
                used: false,
                publication: None,
                retiring: None,
                deadline: None,
                blocked: None,
                starter: None,
                ended: false,
                begun: 0,
                #[cfg(test)]
                writes_sent: 0,
                #[cfg(test)]
                checks_begun: 0,
                #[cfg(test)]
                counts: (0, 0),
                #[cfg(test)]
                settled: 0,
                #[cfg(test)]
                abandoned: 0,
                #[cfg(test)]
                evictions: Vec::new(),
                #[cfg(test)]
                gates: Arc::default(),
                #[cfg(test)]
                epoch_control: false,
            })),
        }
    }

    #[cfg(test)]
    #[must_use]
    pub fn with_fill_mode(self, mode: Arc<dyn crate::priority::ThreadMode>) -> Self {
        self.core().fill_mode = mode;
        self
    }

    fn core(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.core().generation()
    }

    #[cfg(test)]
    #[must_use]
    pub fn begun(&self) -> u64 {
        self.core().begun
    }

    pub fn renew(&self) {
        self.core().renew();
    }

    pub fn attempt(&self, want: Want) {
        let mut c = self.core();
        if c.ended {
            return;
        }
        if c.used && c.sources_current_for(&want) {
            c.renew();
        }
        let same_play = c
            .want
            .as_ref()
            .is_some_and(|w| w.same_files(&want) && w.play == want.play);
        if !same_play {
            c.supersede();
        }
        c.want = Some(want);
    }

    pub fn committed(&self) {
        let mut c = self.core();
        c.used = c.sources_current();
    }

    pub fn forget(&self) {
        let mut c = self.core();
        c.renew();
        c.want = None;
        c.starter = None;
        c.starter_cursor = false;
        if let Some(job) = c.job.take() {
            if let Target::Cursor {
                generation,
                slot,
                version,
                ..
            } = job.target
            {
                c.free_slot(generation, slot, version);
            }
            c.retire(job.job);
        }
    }

    pub fn drop_images(&self) {
        let mut c = self.core();
        c.sources = None;
        c.play = None;
        c.result = None;
    }

    pub fn cursor_request(
        &self,
        dir: PathBuf,
        names: [library::Name; 2],
        neighbours: Vec<CursorId>,
        coord: &Coordinator,
    ) -> CursorRequest {
        let c = self.core();
        CursorRequest {
            id: CursorId { dir, names },
            neighbours,
            cursor_generation: c.cursor_generation,
            subscriber: coord.subscriber(Scope::Cursor),
        }
    }

    pub fn cursor_changed(&self, coord: &Coordinator, row: Option<CursorId>) {
        self.core().cursor_changed(coord, row);
    }

    pub fn entered(&self) {
        self.core().entered = true;
    }

    pub fn rest(&self, request: CursorRequest) {
        let mut c = self.core();
        if !c.ended {
            c.cursor = Some(request);
        }
    }

    pub fn refill(&self, neighbours: Vec<CursorId>) {
        let mut c = self.core();
        if c.ended {
            return;
        }
        c.end_fill_epoch();
        if let Some(request) = c.cursor.as_mut() {
            request.neighbours = neighbours;
            return;
        }
        if c.asked.is_some() && c.asked == c.cursor_row {
            c.fill = Some(Fill {
                cursor_generation: c.cursor_generation,
                rows: neighbours.into(),
            });
        }
    }

    pub fn leave_selection(&self, coord: &Coordinator) {
        let mut c = self.core();
        c.cursor_changed(coord, None);
        c.abandon_fill_read();
        if c.starter_cursor {
            c.starter = None;
            c.starter_cursor = false;
        }
        c.sent = None;
        c.entered = false;
        c.changed = false;
        if c.pending_write.as_ref().is_some_and(|p| p.rx.is_none())
            && let Some(p) = c.pending_write.take()
        {
            c.free_slot(p.generation, p.slot, p.version);
        }
    }

    pub fn cursor_step(
        &self,
        coord: &Coordinator,
        spawner: Spawner,
        publisher: &crate::render_side::ChartPublisher,
    ) {
        let mut c = self.core();
        c.take_finished();
        if c.ended {
            return;
        }
        c.sync_pool(publisher);
        c.send_write(publisher);
        c.starter = Some((coord.clone(), spawner, Some(publisher.clone())));
        c.starter_cursor = true;
        c.begin_if_free();
        c.begin_check(coord, spawner);
    }

    pub fn update_chart(&self, refreshed: bool) -> crate::chart_currency::CursorChart {
        use crate::chart_currency::CursorChart;
        let mut c = self.core();
        let row = c.cursor_row.clone();
        let entered = std::mem::take(&mut c.entered);
        let entry = row
            .as_ref()
            .and_then(|r| c.entries.get(r))
            .map(|e| (e.version, e.state));
        let chart = match (&row, entry) {
            (None, _) => CursorChart::Absent,
            (Some(r), None) if r.names.iter().all(|n| *n == library::Name::None) => {
                CursorChart::Absent
            }
            (Some(_), None) => CursorChart::Pending,
            (Some(_), Some((_, pool::EntryState::Absent))) => CursorChart::Absent,
            (Some(_), Some((_, pool::EntryState::Resident { generation, slot }))) => {
                CursorChart::Resident { generation, slot }
            }
        };
        let version = entry.map(|(v, _)| v);
        if let (Some(r), Some(v)) = (&row, version) {
            let same = c
                .sent
                .as_ref()
                .is_some_and(|s| s.row.as_ref() == Some(r) && s.version == Some(v));
            c.entries.touch(r);
            let rest = c.cursor_generation;
            if let CursorChart::Resident { generation, slot } = chart
                && generation == c.pool_generation
                && let Some(slots) = c.slots.as_mut()
            {
                slots.touch(slot, rest);
            }
            if !same || entered || refreshed {
                c.use_clock += 1;
                let stamp = c.use_clock;
                if let Some(e) = c.entries.get_mut(r) {
                    e.last_use = stamp;
                }
                c.queue_check(r);
            }
        }
        c.sent = Some(Sent {
            row,
            version,
            chart,
        });
        chart
    }

    pub fn take_rearm(&self) -> bool {
        std::mem::take(&mut self.core().rearm)
    }

    pub fn take_changed(&self) -> bool {
        std::mem::take(&mut self.core().changed)
    }

    #[must_use]
    pub fn cursor_waiting(&self) -> bool {
        let c = self.core();
        c.cursor.is_some()
            || c.job
                .as_ref()
                .is_some_and(|j| matches!(j.target, Target::Cursor { .. }))
            || c.pending_write.is_some()
            || c.fill.is_some()
            || c.check.is_some()
            || c.check_queued.is_some()
            || c.rearm
            || c.changed
    }

    #[cfg(test)]
    #[must_use]
    pub fn job_ended(&self) -> bool {
        self.core().job.as_ref().is_some_and(|j| j.job.finished())
    }

    #[cfg(test)]
    #[must_use]
    pub fn entry(&self, id: &CursorId) -> Option<(pool::EntryState, u64, u64, u64)> {
        self.core()
            .entries
            .get(id)
            .map(|e| (e.state, e.version, e.last_use, e.validated))
    }

    #[cfg(all(test, feature = "dev-tools"))]
    #[must_use]
    pub fn cursor_entry(&self) -> Option<(pool::EntryState, u64, u64, u64)> {
        let c = self.core();
        let row = c.cursor_row.as_ref()?;
        c.entries
            .get(row)
            .map(|e| (e.state, e.version, e.last_use, e.validated))
    }

    #[cfg(test)]
    #[must_use]
    pub fn entries(&self) -> usize {
        self.core().entries.len()
    }

    #[cfg(test)]
    #[must_use]
    pub fn slot_states(&self) -> Vec<pool::SlotState> {
        self.core()
            .slots
            .as_ref()
            .map_or_else(Vec::new, pool::Slots::states)
    }

    #[cfg(test)]
    #[must_use]
    pub fn pool_generation(&self) -> u64 {
        self.core().pool_generation
    }

    #[cfg(all(test, feature = "dev-tools"))]
    #[must_use]
    pub fn sent_chart(&self) -> Option<crate::chart_currency::CursorChart> {
        self.core().sent.as_ref().map(|s| s.chart)
    }

    #[cfg(test)]
    #[must_use]
    pub fn writes_sent(&self) -> u64 {
        self.core().writes_sent
    }

    #[cfg(test)]
    #[must_use]
    pub fn checks_begun(&self) -> u64 {
        self.core().checks_begun
    }

    #[cfg(test)]
    #[must_use]
    pub fn checks_pending(&self) -> (bool, bool) {
        let c = self.core();
        (c.check.is_some(), c.check_queued.is_some())
    }

    #[cfg(test)]
    #[must_use]
    pub fn write_pending(&self) -> bool {
        self.core().pending_write.is_some()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    #[must_use]
    pub fn cursor_generation(&self) -> u64 {
        self.core().cursor_generation
    }

    #[cfg(test)]
    pub fn pad_entries(&self, like: Option<&CursorId>, leave: Option<usize>) {
        let mut c = self.core();
        let state = like
            .and_then(|r| c.entries.get(r))
            .map_or(pool::EntryState::Absent, |e| e.state);
        c.entries.pad(state, leave);
    }

    #[cfg(test)]
    #[must_use]
    pub fn fill_state(&self) -> (bool, bool) {
        let c = self.core();
        (c.fill.is_some(), c.fill_off)
    }

    #[cfg(test)]
    #[must_use]
    pub fn cursor_deferred(&self) -> bool {
        self.core().cursor.is_some()
    }

    pub fn result_began(&self) {
        let mut c = self.core();
        c.play = None;
        c.poll_answers();
        if c.publication.as_ref().is_some_and(|p| !p.pending()) {
            c.publication = None;
        }
    }

    #[must_use]
    pub fn facts(&self) -> Option<ImageFacts> {
        let c = self.core();
        c.sources_current()
            .then(|| c.sources.as_ref().map(|(_, _, s)| s.facts()))?
    }

    #[must_use]
    pub fn blocked_for(&self) -> Option<Duration> {
        self.core().blocked.map(|at| at.elapsed())
    }

    #[must_use]
    pub fn take_result(&self) -> Option<ResultImages> {
        let mut c = self.core();
        if !c.sources_current() {
            return None;
        }
        let sources = c.sources.as_ref().map(|(_, _, s)| Arc::clone(s))?;
        let side = c.want.as_ref().and_then(|w| w.result);
        let half = if c.result_current() {
            c.result.take().map(|h| h.fits)
        } else {
            None
        };
        Some(ResultImages {
            sources,
            half,
            side,
        })
    }

    pub fn step(
        &self,
        coord: Option<(&Coordinator, Spawner)>,
        cancel: &dyn Fn() -> bool,
        publish: Option<&crate::render_side::ChartPublisher>,
    ) {
        let mut c = self.core();
        c.take_finished();
        if c.ended {
            return;
        }
        let Some(want) = c.want.clone() else {
            return;
        };
        let generation = c.generation();
        let Some((coord, spawner)) = coord else {
            if c.job.is_some() || !c.needs_job() {
                return;
            }
            c.begun += 1;
            let out = c.run(&want, cancel);
            #[cfg(test)]
            {
                c.counts.0 += out.counts.0;
                c.counts.1 += out.counts.1;
            }
            if !cancel() {
                c.adopt(&want, generation, out);
            }
            return;
        };
        c.starter = Some((coord.clone(), spawner, publish.cloned()));
        c.starter_cursor = false;
        c.begin_if_free();
    }

    pub fn service(&self) {
        let Ok(mut c) = self.core.try_lock() else {
            return;
        };
        c.take_finished();
        c.begin_if_free();
    }

    #[cfg(test)]
    #[must_use]
    pub fn current(&self) -> Option<Arc<ChartImages>> {
        self.core().play_current().cloned()
    }

    #[cfg(test)]
    #[must_use]
    pub fn current_result(&self) -> Option<Arc<ChartImages>> {
        let c = self.core();
        c.result_current()
            .then(|| c.result.as_ref().map(|h| Arc::clone(&h.fits)))?
    }

    #[cfg(test)]
    #[must_use]
    pub fn sources(&self) -> Option<Arc<Sources>> {
        let c = self.core();
        c.sources_current()
            .then(|| c.sources.as_ref().map(|(_, _, s)| Arc::clone(s)))?
    }

    #[cfg(test)]
    #[must_use]
    pub fn ended_jobs(&self) -> (u64, u64) {
        let c = self.core();
        (c.settled, c.abandoned)
    }

    #[cfg(test)]
    #[must_use]
    pub fn counts(&self) -> (u64, u64) {
        self.core().counts
    }

    #[cfg(test)]
    #[must_use]
    pub fn retained(&self) -> u64 {
        self.core().retained_bytes()
    }

    pub fn publish(
        &self,
        render: &crate::render_side::RenderLink,
        request: Option<u64>,
    ) -> Publish {
        let mut c = self.core();
        c.poll_answers();
        let Some(want) = c.want.as_ref() else {
            return Publish::Waiting;
        };
        let play = want.play;
        if c.needs_job() {
            return Publish::Waiting;
        }
        let set = match play {
            Some(_) => match c.play_current() {
                Some(s) => Some(Arc::clone(s)),
                None => return Publish::Waiting,
            },
            None => None,
        };
        let generation = c.generation();
        let now = render.chart_now(generation);
        let asked = c.publication.as_ref().is_some_and(|p| {
            p.generation == generation
                && p.request == request
                && same(p.set.as_ref(), set.as_ref())
                && !p.unsent
                && p.ack.as_ref().is_none_or(|a| a.key.current(&now, request))
        });
        let deadline = match c.deadline {
            Some((g, r, at)) if g == generation && r == request => at,
            _ => {
                let at = Instant::now() + render.answer_bound();
                c.deadline = Some((generation, request, at));
                at
            }
        };
        if !asked {
            c.supersede();
            if c.retiring.is_none() && c.pending_write.is_none() {
                let rx = render.publish_chart_images(generation, request, set.clone());
                c.publication = Some(Publication::sent(
                    generation,
                    request,
                    set.clone(),
                    rx,
                    false,
                ));
            }
        }
        let answered = match c.publication.as_mut() {
            Some(p) => {
                p.poll();
                if p.gone {
                    Some(GONE)
                } else {
                    let now = render.chart_now(generation);
                    p.ack
                        .as_ref()
                        .filter(|a| {
                            a.key.current(&now, request) && same(p.set.as_ref(), set.as_ref())
                        })
                        .map(|a| a.answer)
                }
            }
            None => None,
        };
        match answered {
            Some(a) => Publish::Answered(a),
            None if Instant::now() >= deadline => Publish::Expired,
            None => Publish::Waiting,
        }
    }

    #[must_use]
    pub fn idle(&self) -> bool {
        let c = self.core();
        c.job.is_none() && c.obsolete.is_none() && c.left_behind.is_none()
    }

    #[cfg(test)]
    #[must_use]
    pub fn left_behind_alive(&self) -> bool {
        self.core().left_behind.is_some()
    }

    #[cfg(test)]
    #[must_use]
    pub fn left_behind_bytes(&self) -> u64 {
        self.core().left_behind_bytes()
    }

    #[cfg(test)]
    #[must_use]
    pub fn fill_probe(&self) -> FillProbe {
        let c = self.core();
        let job = c.job.as_ref().and_then(|j| match &j.target {
            Target::Cursor {
                id, version, fill, ..
            } => Some(Probed {
                row: id.clone(),
                version: *version,
                epoch: fill.as_ref().map(|f| f.epoch),
                done: j.job.finished(),
            }),
            Target::Attempt { .. } => None,
        });
        let write = c.pending_write.as_ref().map(|p| Probed {
            row: p.row.clone(),
            version: p.version,
            epoch: match p.role {
                Role::Cursor => None,
                Role::Fill { epoch } => Some(epoch),
            },
            done: p.rx.is_some(),
        });
        FillProbe {
            job,
            left_behind: c.left_behind.as_ref().map(|l| l.job.finished()),
            write,
            fill_epoch: c.fill_epoch,
            flags: [c.cursor.is_some(), c.rearm, c.fill.is_some(), c.fill_off],
            slots: c
                .slots
                .as_ref()
                .map(pool::Slots::states)
                .unwrap_or_default(),
            asked: c.asked.clone(),
            fill_rows: c
                .fill
                .as_ref()
                .map(|f| f.rows.iter().cloned().collect())
                .unwrap_or_default(),
        }
    }

    #[cfg(test)]
    #[must_use]
    pub fn fill_gates(&self) -> Arc<FillGates> {
        Arc::clone(&self.core().gates)
    }

    #[cfg(test)]
    pub fn break_epoch(&self) {
        self.core().epoch_control = true;
    }

    #[cfg(test)]
    #[must_use]
    pub fn take_evictions(&self) -> Vec<(bool, u64)> {
        std::mem::take(&mut self.core().evictions)
    }

    #[cfg(test)]
    pub fn withdraw_cursor_entry(&self) {
        let mut c = self.core();
        if let Some(row) = c.cursor_row.clone()
            && c.entries.get(&row).is_some()
        {
            c.withdraw(&row);
        }
    }

    pub fn end(&self) {
        let mut c = self.core();
        c.ended = true;
        c.want = None;
        c.publication = None;
        c.retiring = None;
        c.starter = None;
        c.starter_cursor = false;
        c.sources = None;
        c.play = None;
        c.result = None;
        c.blocked = None;
        c.cursor = None;
        c.cursor_row = None;
        c.asked = None;
        c.fill = None;
        c.entries.clear();
        c.slots = None;
        c.pool_generation = 0;
        c.pending_write = None;
        c.check_queued = None;
        c.sent = None;
        c.rearm = false;
        c.changed = false;
        let deadline = Instant::now() + STOP_WAIT;
        let jobs = [
            c.job.take().map(|j| j.job),
            c.obsolete.take(),
            c.left_behind.take().map(|l| l.job),
        ];
        let check = c.check.take().map(|k| k.job);
        let ended = jobs
            .into_iter()
            .flatten()
            .map(|job| end_job(job, deadline))
            .chain(check.map(|job| end_job(job, deadline)));
        #[cfg(test)]
        for abandoned in ended {
            c.settled += 1;
            c.abandoned += u64::from(abandoned);
        }
        #[cfg(not(test))]
        ended.for_each(drop);
    }
}

fn end_job<T: Clone>(job: OwnedJob<T>, deadline: Instant) -> bool {
    let bound = deadline.saturating_duration_since(Instant::now());
    match job.settle(bound, &Instant::now, &mut || Some(())) {
        Settled::Joined {
            after_panic: Some(p),
            ..
        } => {
            log::warn!("chart images: the worker stopped unexpectedly: {}", p.0);
            false
        }
        Settled::Joined { .. } => false,
        Settled::Abandoned { .. } => {
            log::warn!("chart images: the worker was left to end with the process");
            true
        }
    }
}

fn same(a: Option<&Arc<ChartImages>>, b: Option<&Arc<ChartImages>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

fn run_job(
    want: &Want,
    prior: Option<&Arc<Sources>>,
    fresh: bool,
    halves: [Option<&Half>; 2],
    derive: [bool; 2],
    cancel: &dyn Fn() -> bool,
) -> JobOut {
    #[cfg(test)]
    let before = COUNTS.with(std::cell::Cell::get);
    #[cfg(test)]
    assert!(
        !PANIC.swap(false, std::sync::atomic::Ordering::AcqRel),
        "an injected panic of the images' job"
    );
    let sources = match prior {
        Some(p) if !fresh => Arc::clone(p),
        _ => Arc::new(read_sources(want, prior.map(AsRef::as_ref), cancel)),
    };
    let [play_prior, result_prior] = halves;
    let [derive_play, derive_result] = derive;
    let play = want
        .play
        .filter(|_| derive_play)
        .map(|side| Arc::new(derive_half(&sources, side, play_prior, None, cancel)));
    let other = play.as_deref().or(play_prior.map(|h| h.fits.as_ref()));
    let result = want
        .result
        .filter(|_| derive_result)
        .map(|side| Arc::new(derive_half(&sources, side, result_prior, other, cancel)));
    JobOut {
        sources,
        fresh,
        play,
        result,
        #[cfg(test)]
        counts: COUNTS.with(|c| {
            let (d, f) = c.get();
            (d - before.0, f - before.1)
        }),
    }
}

fn run_cursor_job(
    id: &CursorId,
    cells: chart_image::ChartCells,
    cancel: &dyn Fn() -> bool,
) -> Output {
    #[cfg(test)]
    let before = COUNTS.with(std::cell::Cell::get);
    #[cfg(test)]
    assert!(
        !PANIC.swap(false, std::sync::atomic::Ordering::AcqRel),
        "an injected panic of the images' job"
    );
    let fits = Arc::new(read_row(id, cells, cancel));
    Output::Cursor {
        fits,
        #[cfg(test)]
        counts: COUNTS.with(|c| {
            let (d, f) = c.get();
            (d - before.0, f - before.1)
        }),
    }
}

impl Core {
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn cursor_changed(&mut self, coord: &Coordinator, row: Option<CursorId>) {
        self.cursor_generation += 1;
        self.cursor = None;
        coord.advance(Scope::Cursor);
        self.cursor_row = row;
        self.asked = None;
        self.fill = None;
        self.rearm = false;
        self.end_fill_epoch();
    }

    fn play_pending(&self) -> bool {
        self.publication.as_ref().is_some_and(Publication::pending)
    }

    fn held_back(&self) -> bool {
        self.job.is_some()
            || self.obsolete.is_some()
            || self.retiring.is_some()
            || self.play_pending()
            || self.pending_write.is_some()
    }

    fn renew(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.supersede();
        self.used = false;
    }

    fn supersede(&mut self) {
        let p = self.publication.take();
        self.retire_publication(p);
    }

    fn retire_publication(&mut self, p: Option<Publication>) {
        if let Some(mut p) = p {
            p.poll();
            if p.pending() && self.retiring.is_none() {
                self.retiring = Some(p);
            }
        }
    }

    fn poll_answers(&mut self) {
        if let Some(r) = &mut self.retiring {
            r.poll();
            if !r.pending() {
                self.retiring = None;
            }
        }
        if let Some(p) = &mut self.publication {
            p.poll();
        }
        self.poll_write();
    }

    fn free_slot(&mut self, generation: u64, slot: u16, version: u64) {
        if generation == self.pool_generation
            && let Some(slots) = self.slots.as_mut()
        {
            slots.free(slot, version);
        }
    }

    fn adopt_entry(&mut self, (row, role): (CursorId, Role), entry: pool::Entry) {
        let (version, state) = (entry.version, entry.state);
        let cursor = self.cursor_row.as_ref() == Some(&row);
        let fill = matches!(role, Role::Fill { .. });
        let pins = self.fill_pins();
        let (generation, rest, slots) = (
            self.pool_generation,
            self.cursor_generation,
            self.slots.as_ref(),
        );
        let free = cursor && !fill;
        let evictable = |e: &pool::Entry| free || !protected(e, generation, rest, slots, pins);
        let (kept, gone) = self.entries.insert(row, entry, &evictable);
        #[cfg(test)]
        self.evictions
            .extend(gone.iter().map(|e| (fill, e.version)));
        for e in gone {
            if let pool::EntryState::Resident { generation, slot } = e.state {
                self.free_slot(generation, slot, e.version);
            }
        }
        if !kept && let pool::EntryState::Resident { generation, slot } = state {
            self.free_slot(generation, slot, version);
        }
        if !kept && fill {
            self.fill = None;
        }
        if cursor {
            self.changed = true;
        }
        log::debug!(
            "chart images: {} entries, {} bytes",
            self.entries.len(),
            self.entries.bytes()
        );
    }

    fn poll_write(&mut self) {
        let Some(rx) = self.pending_write.as_ref().and_then(|p| p.rx.as_ref()) else {
            return;
        };
        let answer = match rx.try_recv() {
            Ok(answer) => answer,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(render::PoolWriteError::Stale),
        };
        let Some(p) = self.pending_write.take() else {
            return;
        };
        match answer {
            Ok(()) if p.generation == self.pool_generation => {
                if let Some(slots) = self.slots.as_mut() {
                    slots.set(
                        p.slot,
                        pool::SlotState::Resident { version: p.version },
                        p.rest,
                    );
                }
                let bindings = [
                    p.fits.read(ChartImage::Stage).binding.clone(),
                    p.fits.read(ChartImage::Banner).binding.clone(),
                ];
                let state = pool::EntryState::Resident {
                    generation: p.generation,
                    slot: p.slot,
                };
                self.adopt_entry(
                    (p.row, p.role),
                    pool::Entry::new(p.version, bindings, state),
                );
            }
            Ok(()) => {}
            Err(e) => {
                log::info!("chart images: the pool write was not applied: {e}");
                self.free_slot(p.generation, p.slot, p.version);
            }
        }
    }

    fn send_write(&mut self, publisher: &crate::render_side::ChartPublisher) {
        let Some(p) = self.pending_write.as_mut().filter(|p| p.rx.is_none()) else {
            return;
        };
        let (reply, rx) = mpsc::sync_channel(1);
        publisher.write_pool(Box::new(crate::render_side::PoolWrite {
            generation: p.generation,
            slot: p.slot,
            fits: Arc::clone(&p.fits),
            reply,
        }));
        p.rx = Some(rx);
        #[cfg(test)]
        {
            self.writes_sent += 1;
        }
    }

    fn sync_pool(&mut self, publisher: &crate::render_side::ChartPublisher) {
        let (layout, _) = publisher.pool_now();
        let generation = layout.map_or(0, |l| l.generation);
        let first = !std::mem::replace(&mut self.pool_read, true);
        if generation == self.pool_generation {
            if first {
                log::info!("chart images: no pool");
            }
            return;
        }
        match layout {
            Some(l) => log::info!(
                "chart images: pool generation {}, {} slots, cells {:?} and {:?} in {} layers of {}",
                l.generation,
                l.slots,
                l.cells.stage.map(chart_image::Slot::size),
                l.cells.banner.map(chart_image::Slot::size),
                l.layers,
                l.side
            ),
            None => log::info!("chart images: no pool"),
        }
        let resident = self
            .cursor_row
            .as_ref()
            .and_then(|r| self.entries.get(r))
            .is_some_and(|e| matches!(e.state, pool::EntryState::Resident { .. }));
        self.pool_generation = generation;
        self.slots = layout.map(pool::Slots::new);
        self.entries.drop_resident();
        if self.pending_write.as_ref().is_some_and(|p| p.rx.is_none()) {
            self.pending_write = None;
        }
        self.fill = None;
        self.end_fill_epoch();
        if resident {
            self.changed = true;
        }
        if generation != 0
            && let Some(row) = &self.cursor_row
            && self.asked.as_ref() == Some(row)
        {
            self.rearm = true;
        }
    }

    fn queue_check(&mut self, row: &CursorId) {
        let Some(e) = self.entries.get(row) else {
            return;
        };
        if e.last_use <= e.validated {
            return;
        }
        let (version, last_use) = (e.version, e.last_use);
        if self
            .check
            .as_ref()
            .is_some_and(|k| &k.row == row && k.version == version && k.covers >= last_use)
        {
            return;
        }
        if let Some((r, v)) = &self.check_queued {
            if r == row && *v == version {
                return;
            }
            let newer = self
                .entries
                .get(r)
                .filter(|e| e.version == *v && e.last_use > e.validated)
                .is_some_and(|e| e.last_use > last_use);
            if r != row && newer {
                return;
            }
        }
        self.check_queued = Some((row.clone(), version));
    }

    fn begin_check(&mut self, coord: &Coordinator, spawner: Spawner) {
        if self.check.is_some() || self.ended {
            return;
        }
        let Some((row, version)) = self.check_queued.take() else {
            return;
        };
        let Some(e) = self.entries.get(&row).filter(|e| e.version == version) else {
            return;
        };
        let covers = e.last_use;
        let generation = match e.state {
            pool::EntryState::Resident { generation, .. } => Some(generation),
            pool::EntryState::Absent => None,
        };
        let (id, bindings) = (row.clone(), e.bindings.clone());
        let key = JobKey {
            kind: JobKind::ChartCheck,
            path: row.dir.clone(),
            speed: bms_model::Speed::NORMAL,
        };
        let spawned = coord.spawn_owned(
            spawner,
            key,
            (Class::Foreground, false, Owner::Foreground),
            coord.subscriber(Scope::Folder),
            |_| {},
            move |_| unchanged(&id, &bindings),
        );
        match spawned {
            Ok(job) => {
                #[cfg(test)]
                {
                    self.checks_begun += 1;
                }
                self.check = Some(Check {
                    row,
                    version,
                    generation,
                    covers,
                    job,
                });
            }
            Err(e) => {
                log::warn!("chart images: {e}");
                if !std::mem::replace(&mut self.check_retried, true) {
                    self.check_queued = Some((row, version));
                }
            }
        }
    }

    fn check_finished(&mut self) {
        if !self.check.as_ref().is_some_and(|k| k.job.finished()) {
            return;
        }
        let Some(k) = self.check.take() else {
            return;
        };
        let outcome = k.job.poll().map(|o| o.outcome);
        end_job(k.job, Instant::now() + STOP_WAIT);
        let same = match outcome {
            Some(Outcome::Done(same)) => {
                self.check_retried = false;
                Some(same)
            }
            Some(Outcome::Panicked(p)) => {
                log::warn!("chart images: a check stopped unexpectedly: {}", p.0);
                None
            }
            Some(Outcome::Cancelled) | None => return,
        };
        let Some(e) = self.entries.get_mut(&k.row) else {
            return;
        };
        let generation = match e.state {
            pool::EntryState::Resident { generation, .. } => Some(generation),
            pool::EntryState::Absent => None,
        };
        if e.version != k.version || generation != k.generation {
            return;
        }
        let Some(same) = same else {
            if !std::mem::replace(&mut self.check_retried, true) {
                self.queue_check(&k.row);
            }
            return;
        };
        if same {
            e.validated = e.validated.max(k.covers);
            self.queue_check(&k.row);
            return;
        }
        log::info!(
            "chart images: {} changed since it was read",
            k.row.dir.display()
        );
        self.withdraw(&k.row);
    }

    fn withdraw(&mut self, row: &CursorId) {
        if let Some(e) = self.entries.remove(row)
            && let pool::EntryState::Resident { generation, slot } = e.state
        {
            self.free_slot(generation, slot, e.version);
        }
        if self.cursor_row.as_ref() == Some(row) {
            self.changed = true;
            self.rearm = true;
            self.end_fill_epoch();
        }
    }

    fn end_fill_epoch(&mut self) {
        self.fill_epoch += 1;
        if let Some(Job {
            target: Target::Cursor { fill: Some(_), .. },
            job,
        }) = &self.job
        {
            job.stop();
        }
        if self
            .pending_write
            .as_ref()
            .is_some_and(|p| p.rx.is_none() && matches!(p.role, Role::Fill { .. }))
            && let Some(p) = self.pending_write.take()
        {
            self.free_slot(p.generation, p.slot, p.version);
        }
    }

    fn role_current(&self, role: Role) -> bool {
        #[cfg(test)]
        if self.epoch_control {
            return true;
        }
        match role {
            Role::Cursor => true,
            Role::Fill { epoch } => epoch == self.fill_epoch,
        }
    }

    fn left_behind_bytes(&self) -> u64 {
        if self.left_behind.is_some() {
            LEFT_BEHIND_BYTES
        } else {
            0
        }
    }

    fn fill_pins(&self) -> [Option<u16>; 2] {
        self.starter
            .as_ref()
            .and_then(|(_, _, p)| p.as_ref())
            .map_or([None, None], |p| {
                pins(self.sent.as_ref(), self.pool_generation, p)
            })
    }

    fn abandon_fill_read(&mut self) {
        if !self
            .job
            .as_ref()
            .is_some_and(|j| matches!(j.target, Target::Cursor { fill: Some(_), .. }))
            || self.left_behind.is_some()
        {
            return;
        }
        let Some(Job {
            target:
                Target::Cursor {
                    generation,
                    slot,
                    version,
                    fill: Some(FillRead { mode, .. }),
                    ..
                },
            job,
        }) = self.job.take()
        else {
            return;
        };
        job.stop();
        self.free_slot(generation, slot, version);
        log::info!(
            "chart images: a fill read left behind, {LEFT_BEHIND_BYTES} bytes counted until it ends"
        );
        self.left_behind = Some(LeftBehind { job, mode });
    }

    fn retire(&mut self, job: OwnedJob<Arc<Output>>) {
        if let Some(old) = self.obsolete.take() {
            settle_logged(old);
        }
        self.obsolete = Some(job);
    }

    fn sources_current_for(&self, want: &Want) -> bool {
        self.sources
            .as_ref()
            .is_some_and(|(w, g, _)| w.same_files(want) && *g == self.generation())
    }

    fn sources_current(&self) -> bool {
        self.want
            .as_ref()
            .is_some_and(|w| self.sources_current_for(w))
    }

    fn half_current<'a>(&'a self, half: Option<&'a Half>, side: Option<u32>) -> Option<&'a Half> {
        let side = side?;
        let sources = self.sources.as_ref().map(|(_, _, s)| s)?;
        half.filter(|h| {
            self.sources_current()
                && h.side == side
                && h.generation == self.generation()
                && Arc::ptr_eq(&h.from, sources)
        })
    }

    fn play_current(&self) -> Option<&Arc<ChartImages>> {
        let side = self.want.as_ref()?.play;
        self.half_current(self.play.as_ref(), side).map(|h| &h.fits)
    }

    fn result_current(&self) -> bool {
        let side = self.want.as_ref().and_then(|w| w.result);
        self.half_current(self.result.as_ref(), side).is_some()
    }

    fn needs_job(&self) -> bool {
        let Some(want) = &self.want else {
            return false;
        };
        !self.sources_current()
            || (want.play.is_some() && self.play_current().is_none())
            || (want.result.is_some() && !self.result_current())
    }

    fn priors(&self) -> (Option<Arc<Sources>>, Option<Half>, Option<Half>) {
        let copy = |h: &Half| Half {
            side: h.side,
            generation: h.generation,
            from: Arc::clone(&h.from),
            fits: Arc::clone(&h.fits),
        };
        (
            self.sources.as_ref().map(|(_, _, s)| Arc::clone(s)),
            self.play.as_ref().map(copy),
            self.result.as_ref().map(copy),
        )
    }

    fn work(&self) -> (bool, [bool; 2]) {
        let want = self.want.as_ref();
        (
            !self.sources_current(),
            [
                want.is_some_and(|w| w.play.is_some()) && self.play_current().is_none(),
                want.is_some_and(|w| w.result.is_some()) && !self.result_current(),
            ],
        )
    }

    fn run(&self, want: &Want, cancel: &dyn Fn() -> bool) -> JobOut {
        let (prior, play, result) = self.priors();
        let (fresh, derive) = self.work();
        run_job(
            want,
            prior.as_ref(),
            fresh,
            [play.as_ref(), result.as_ref()],
            derive,
            cancel,
        )
    }

    fn adopt(&mut self, want: &Want, generation: u64, out: JobOut) {
        let Some(now) = self.want.clone() else {
            return;
        };
        if generation != self.generation() || !now.same_files(want) {
            return;
        }
        let sources = match (&self.sources, out.fresh) {
            (Some((_, g, s)), false) if *g == generation => Arc::clone(s),
            _ => {
                log_absent(&out.sources);
                let s = Arc::clone(&out.sources);
                self.sources = Some((want.clone(), generation, out.sources));
                s
            }
        };
        let half = |side: Option<u32>, fits: Option<Arc<ChartImages>>, asked: Option<u32>| match (
            side, fits,
        ) {
            (Some(side), Some(fits)) if asked == Some(side) => Some(Half {
                side,
                generation,
                from: Arc::clone(&sources),
                fits,
            }),
            _ => None,
        };
        if let Some(h) = half(want.play, out.play, now.play) {
            self.play = Some(h);
        }
        if let Some(h) = half(want.result, out.result, now.result) {
            self.result = Some(h);
        }
        log::info!(
            "chart images: read; {} bytes retained, {} counted for a fill read left behind",
            self.retained_bytes(),
            self.left_behind_bytes()
        );
    }

    fn take_finished(&mut self) {
        self.poll_answers();
        self.check_finished();
        if self.obsolete.as_ref().is_some_and(OwnedJob::finished)
            && let Some(old) = self.obsolete.take()
        {
            settle_logged(old);
        }
        if self.left_behind.as_ref().is_some_and(|l| l.job.finished())
            && let Some(old) = self.left_behind.take()
        {
            settle_logged(old.job);
            log::info!(
                "chart images: the fill read left behind ended, its {LEFT_BEHIND_BYTES} bytes no longer counted"
            );
            if old.mode.refused() {
                self.fill_off = true;
                self.fill = None;
            }
        }
        let Some(job) = self.job.take() else {
            return;
        };
        if !job.job.finished() {
            self.job = Some(job);
            return;
        }
        let outcome = job.job.poll().map(|o| o.outcome);
        settle_logged(job.job);
        match job.target {
            Target::Attempt {
                want,
                generation,
                fresh,
                derive,
            } => self.attempt_finished(&want, generation, (fresh, derive), outcome),
            Target::Cursor {
                id,
                cursor_generation,
                generation,
                slot,
                version,
                fill,
            } => {
                if fill.as_ref().is_some_and(|f| f.mode.refused()) {
                    self.fill_off = true;
                    self.fill = None;
                }
                let role = fill.map_or(Role::Cursor, |f| Role::Fill { epoch: f.epoch });
                self.cursor_finished(
                    (id, role),
                    cursor_generation,
                    (generation, slot, version),
                    outcome,
                );
            }
        }
    }

    fn attempt_finished(
        &mut self,
        want: &Want,
        generation: u64,
        (fresh, derive): (bool, [bool; 2]),
        outcome: Option<Outcome<Arc<Output>>>,
    ) {
        let (out, sent) = match outcome {
            Some(Outcome::Done(out)) => match &*out {
                Output::Attempt(out) => (Some(out.clone()), true),
                Output::Cursor { .. } => (None, false),
            },
            Some(Outcome::Panicked(p)) => {
                log::warn!("chart images: the worker stopped unexpectedly: {}", p.0);
                (Some(failed_out(want, fresh, derive)), false)
            }
            Some(Outcome::Cancelled) | None => (None, false),
        };
        let Some(out) = out else {
            return;
        };
        #[cfg(test)]
        {
            self.counts.0 += out.counts.0;
            self.counts.1 += out.counts.1;
        }
        let current = generation == self.generation()
            && self.want.as_ref().is_some_and(|w| w.same_files(want));
        if current
            && matches!(derive, [true, _])
            && self.want.as_ref().is_some_and(|w| w.play == want.play)
            && let Some(p) = self
                .publication
                .as_mut()
                .filter(|p| p.awaits_job(generation))
        {
            p.job_ended(out.play.as_ref().filter(|_| sent));
        }
        self.adopt(want, generation, out);
    }

    fn cursor_finished(
        &mut self,
        (id, role): (CursorId, Role),
        cursor_generation: u64,
        (generation, slot, version): (u64, u16, u64),
        outcome: Option<Outcome<Arc<Output>>>,
    ) {
        let fits = match outcome {
            Some(Outcome::Done(out)) => match &*out {
                Output::Cursor {
                    fits,
                    #[cfg(test)]
                    counts,
                } => {
                    #[cfg(test)]
                    {
                        self.counts.0 += counts.0;
                        self.counts.1 += counts.1;
                    }
                    Some(Arc::clone(fits))
                }
                Output::Attempt(_) => None,
            },
            Some(Outcome::Panicked(p)) => {
                log::warn!("chart images: the worker stopped unexpectedly: {}", p.0);
                None
            }
            Some(Outcome::Cancelled) | None => None,
        };
        let current = cursor_generation == self.cursor_generation
            && generation == self.pool_generation
            && self.role_current(role);
        let read =
            [ChartImage::Stage, ChartImage::Banner].map(|w| fits.as_ref().map(|f| f.read(w)));
        let whole = read.iter().all(|r| r.is_some_and(reusable));
        let Some(fits) = fits.filter(|_| current && whole) else {
            self.free_slot(generation, slot, version);
            return;
        };
        log_absent(&fits);
        let [stage, _, banner] = fits.fitted();
        if stage.is_none() && banner.is_none() {
            self.free_slot(generation, slot, version);
            let bindings = [
                fits.read(ChartImage::Stage).binding.clone(),
                fits.read(ChartImage::Banner).binding.clone(),
            ];
            self.adopt_entry(
                (id, role),
                pool::Entry::new(version, bindings, pool::EntryState::Absent),
            );
            return;
        }
        self.pending_write = Some(PendingWrite {
            generation,
            slot,
            rest: cursor_generation,
            row: id,
            version,
            role,
            fits,
            rx: None,
        });
    }

    fn begin_if_free(&mut self) {
        let Some((coord, spawner, publish)) = self.starter.clone() else {
            return;
        };
        if self.ended {
            self.starter = None;
            return;
        }
        let Some(want) = self.want.clone() else {
            if self.starter_cursor {
                self.begin_cursor(&coord, spawner, publish.as_ref());
                self.begin_fill(&coord, spawner, publish.as_ref());
            } else {
                self.starter = None;
            }
            return;
        };
        let generation = self.generation();
        let terminal = match want.play {
            None => Some(None),
            Some(_) => self.play_current().map(|s| Some(Arc::clone(s))),
        };
        let mut published = true;
        if let Some(set) = terminal {
            published = publish
                .as_ref()
                .is_none_or(|p| self.publish_now(p, generation, set));
        }
        if !self.needs_job() {
            self.blocked = None;
            if published {
                self.starter = None;
            }
            return;
        }
        if self.job.is_some() || self.obsolete.is_some() {
            return;
        }
        if self.held_back() {
            self.blocked.get_or_insert_with(Instant::now);
            return;
        }
        self.blocked = None;
        let (prior, play_prior, result_prior) = self.priors();
        let (fresh, derive) = self.work();
        let [derives_play, _] = derive;
        self.begun += 1;
        let key = JobKey {
            kind: JobKind::ChartImages,
            path: want.dir.clone(),
            speed: bms_model::Speed::NORMAL,
        };
        let read = want.clone();
        let (sender, rx) = match &publish {
            Some(p) if derives_play => {
                let (reply, rx) = mpsc::sync_channel(1);
                (Some((p.clone(), reply)), Some(rx))
            }
            _ => (None, None),
        };
        let spawned = coord.spawn_owned(
            spawner,
            key,
            (Class::Foreground, false, Owner::Foreground),
            coord.subscriber(Scope::Choice),
            |_| {},
            move |ctx| {
                let out = run_job(
                    &read,
                    prior.as_ref(),
                    fresh,
                    [play_prior.as_ref(), result_prior.as_ref()],
                    derive,
                    &|| ctx.cancelled(),
                );
                if let Some((p, reply)) = sender
                    && !ctx.cancelled()
                {
                    p.publish(generation, None, out.play.clone(), reply);
                }
                Arc::new(Output::Attempt(out))
            },
        );
        match spawned {
            Ok(job) => {
                if let Some(rx) = rx {
                    self.supersede();
                    self.publication = Some(Publication::sent(generation, None, None, rx, true));
                }
                self.job = Some(Job {
                    target: Target::Attempt {
                        want,
                        generation,
                        fresh,
                        derive,
                    },
                    job,
                });
            }
            Err(e) => {
                log::warn!("chart images: {e}");
                let out = failed_out(&want, fresh, derive);
                self.adopt(&want, generation, out);
                self.begin_if_free();
            }
        }
    }

    fn begin_cursor(
        &mut self,
        coord: &Coordinator,
        spawner: Spawner,
        publish: Option<&crate::render_side::ChartPublisher>,
    ) {
        if self.held_back() {
            return;
        }
        let Some(request) = self.cursor.take() else {
            return;
        };
        if request.cursor_generation != self.cursor_generation {
            return;
        }
        self.asked = Some(request.id.clone());
        self.fill = Some(Fill {
            cursor_generation: self.cursor_generation,
            rows: request.neighbours.iter().cloned().collect(),
        });
        if self.entries.get(&request.id).is_some() {
            return;
        }
        if request.id.names.iter().all(|n| *n == library::Name::None) {
            self.versions += 1;
            let entry = pool::Entry::new(
                self.versions,
                [
                    chart_image::Binding::NoHeader,
                    chart_image::Binding::NoHeader,
                ],
                pool::EntryState::Absent,
            );
            self.adopt_entry((request.id, Role::Cursor), entry);
            return;
        }
        let Some((slots, publish)) = self.slots.as_mut().zip(publish) else {
            return;
        };
        let generation = slots.layout().generation;
        let pins = pins(self.sent.as_ref(), generation, publish);
        let Some((slot, evicted)) = slots.admit(pins) else {
            self.cursor = Some(request);
            return;
        };
        let cells = slots.layout().cells;
        self.versions += 1;
        let version = self.versions;
        slots.set(
            slot,
            pool::SlotState::Writing { version },
            self.cursor_generation,
        );
        if let Some(row) = evicted.and_then(|v| self.entries.by_version(v)).cloned()
            && let Some(gone) = self.entries.remove(&row)
        {
            #[cfg(test)]
            self.evictions.push((false, gone.version));
            let _ = gone;
        }
        let CursorRequest { id, subscriber, .. } = request;
        self.begun += 1;
        let key = JobKey {
            kind: JobKind::ChartImages,
            path: id.dir.clone(),
            speed: bms_model::Speed::NORMAL,
        };
        let read = id.clone();
        let spawned = coord.spawn_owned(
            spawner,
            key,
            (Class::Foreground, false, Owner::Foreground),
            subscriber,
            |_| {},
            move |ctx| Arc::new(run_cursor_job(&read, cells, &|| ctx.cancelled())),
        );
        match spawned {
            Ok(job) => {
                self.job = Some(Job {
                    target: Target::Cursor {
                        id,
                        cursor_generation: self.cursor_generation,
                        generation,
                        slot,
                        version,
                        fill: None,
                    },
                    job,
                });
            }
            Err(e) => {
                log::warn!("chart images: {e}");
                self.free_slot(generation, slot, version);
            }
        }
    }

    fn begin_fill(
        &mut self,
        coord: &Coordinator,
        spawner: Spawner,
        publish: Option<&crate::render_side::ChartPublisher>,
    ) {
        if self.held_back()
            || self.cursor.is_some()
            || self.ended
            || self.rearm
            || self.left_behind.is_some()
        {
            return;
        }
        let rest = self.cursor_generation;
        if self.fill_off
            || coord.caps().speculative == 0
            || !self
                .fill
                .as_ref()
                .is_some_and(|f| f.cursor_generation == rest)
        {
            self.fill = None;
            return;
        }
        let (Some(publish), Some(generation)) =
            (publish, self.slots.as_ref().map(|s| s.layout().generation))
        else {
            self.fill = None;
            return;
        };
        let pins = pins(self.sent.as_ref(), generation, publish);
        let slots = self.slots.as_ref();
        if !self
            .entries
            .has_room(&|e| !protected(e, generation, rest, slots, pins))
        {
            self.fill = None;
            return;
        }
        let (row, slot, evicted, cells) = loop {
            let (Some(fill), Some(slots)) = (self.fill.as_mut(), self.slots.as_mut()) else {
                return;
            };
            let Some(row) = fill.rows.pop_front() else {
                self.fill = None;
                return;
            };
            match self.entries.get(&row).map(|e| e.state) {
                Some(pool::EntryState::Resident {
                    generation: g,
                    slot,
                }) => {
                    if g == generation {
                        slots.touch(slot, rest);
                    }
                    continue;
                }
                Some(pool::EntryState::Absent) => continue,
                None => {}
            }
            if row.names.iter().all(|n| *n == library::Name::None) {
                continue;
            }
            let Some((slot, evicted)) = slots.admit_within(pins, rest) else {
                self.fill = None;
                return;
            };
            break (row, slot, evicted, slots.layout().cells);
        };
        self.versions += 1;
        let version = self.versions;
        if let Some(slots) = self.slots.as_mut() {
            slots.set(slot, pool::SlotState::Writing { version }, rest);
        }
        if let Some(row) = evicted.and_then(|v| self.entries.by_version(v)).cloned()
            && let Some(gone) = self.entries.remove(&row)
        {
            #[cfg(test)]
            self.evictions.push((true, gone.version));
            let _ = gone;
        }
        self.begun += 1;
        let key = JobKey {
            kind: JobKind::ChartImageFill,
            path: row.dir.clone(),
            speed: bms_model::Speed::NORMAL,
        };
        let mode =
            crate::page_jobs::JobMode::new(Arc::clone(&self.fill_mode), "chart images: fill");
        let epoch = self.fill_epoch;
        let (hook, stop) = (Arc::clone(&mode), Arc::clone(&mode));
        #[cfg(test)]
        let gates = Arc::clone(&self.gates);
        let read = row.clone();
        let spawned = coord.spawn_owned(
            spawner,
            key,
            (Class::Speculative, false, Owner::Speculative),
            coord.subscriber(Scope::Cursor),
            move |class| hook.on_class(class),
            move |ctx| {
                #[cfg(test)]
                gates.wait(FillGate::Begun);
                let out = run_cursor_job(&read, cells, &|| ctx.cancelled() || stop.refused());
                #[cfg(test)]
                gates.wait(FillGate::Read);
                Arc::new(out)
            },
        );
        match spawned {
            Ok(job) => {
                self.job = Some(Job {
                    target: Target::Cursor {
                        id: row,
                        cursor_generation: rest,
                        generation,
                        slot,
                        version,
                        fill: Some(FillRead { epoch, mode }),
                    },
                    job,
                });
            }
            Err(e) => {
                log::warn!("chart images: {e}");
                self.free_slot(generation, slot, version);
                self.fill = None;
            }
        }
    }

    fn publish_now(
        &mut self,
        publisher: &crate::render_side::ChartPublisher,
        generation: u64,
        set: Option<Arc<ChartImages>>,
    ) -> bool {
        self.poll_answers();
        let asked = self.publication.as_ref().is_some_and(|p| {
            p.generation == generation
                && p.request.is_none()
                && same(p.set.as_ref(), set.as_ref())
                && !p.unsent
        });
        if asked {
            return true;
        }
        self.supersede();
        if self.retiring.is_some() || self.pending_write.is_some() {
            return false;
        }
        let (reply, rx) = mpsc::sync_channel(1);
        publisher.publish(generation, None, set.clone(), reply);
        self.publication = Some(Publication::sent(generation, None, set, rx, false));
        true
    }

    fn retained_bytes(&self) -> u64 {
        let mut seen: Vec<&Arc<ChartImages>> = Vec::new();
        let mut total = 0_u64;
        let sets = self
            .sources
            .iter()
            .map(|(_, _, s)| s)
            .chain(self.play.iter().map(|h| &h.fits))
            .chain(self.result.iter().map(|h| &h.fits))
            .chain(self.pending_write.iter().map(|p| &p.fits))
            .chain(
                [&self.publication, &self.retiring]
                    .into_iter()
                    .flatten()
                    .filter_map(|p| p.set.as_ref()),
            );
        for s in sets {
            if !seen.iter().any(|k| Arc::ptr_eq(k, s)) {
                total = total.saturating_add(s.bytes());
                seen.push(s);
            }
        }
        total
    }
}

fn pins(
    sent: Option<&Sent>,
    generation: u64,
    publish: &crate::render_side::ChartPublisher,
) -> [Option<u16>; 2] {
    let in_pool =
        |chart: Option<(u64, u16)>| chart.filter(|&(g, _)| g == generation).map(|(_, s)| s);
    let sent = sent.and_then(|s| match s.chart {
        crate::chart_currency::CursorChart::Resident { generation, slot } => {
            Some((generation, slot))
        }
        _ => None,
    });
    let (_, displayed) = publish.pool_now();
    [
        in_pool(sent),
        in_pool(crate::chart_currency::CursorChart::unpack(displayed)),
    ]
}

fn protected(
    e: &pool::Entry,
    generation: u64,
    rest: u64,
    slots: Option<&pool::Slots>,
    pins: [Option<u16>; 2],
) -> bool {
    match e.state {
        pool::EntryState::Resident {
            generation: g,
            slot,
        } if g == generation => {
            pins.contains(&Some(slot)) || slots.and_then(|s| s.rest_of(slot)) == Some(rest)
        }
        _ => false,
    }
}

fn settle_logged(job: OwnedJob<Arc<Output>>) {
    if let Settled::Joined {
        after_panic: Some(p),
        ..
    } = job.settle(STOP_WAIT, &Instant::now, &mut || Some(()))
    {
        log::warn!("chart images: the worker stopped unexpectedly: {}", p.0);
    }
}

fn log_absent(set: &ChartImages) {
    for which in ChartImage::ALL {
        match &set.read(which).image {
            Ok(_) | Err(Absent::NoHeader | Absent::Cancelled) => {}
            Err(why) => {
                let name = match which {
                    ChartImage::Stage => "stage file",
                    ChartImage::Back => "back image",
                    ChartImage::Banner => "banner",
                };
                log::warn!("chart: the {name} is not shown: {why}");
                eprintln!("chart: the {name} is not shown: {why}");
            }
        }
    }
}

#[must_use]
pub fn folder(path: &Path) -> PathBuf {
    path.parent().map_or_else(PathBuf::new, Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use game::coord::{Caps, Coordinator, JobKind, Scope, Spawner};
    use skin_model::chart_image::{Absent, ChartImage};

    use super::{ChartImageWorker, Want};

    const CAPS: Caps = Caps {
        foreground: 4,
        speculative: 1,
    };
    const SIDE: u32 = 2_048;

    fn png(dir: &Path, name: &str, [w, h]: [u32; 2], [r, g, b]: [u8; 3]) {
        let file = std::fs::File::create(dir.join(name)).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let texels = [r, g, b, 255].repeat(usize::try_from(w * h).unwrap());
        e.write_header().unwrap().write_image_data(&texels).unwrap();
    }

    fn want(dir: &Path, side: Option<u32>) -> Want {
        Want {
            dir: dir.to_path_buf(),
            names: ["s.png".to_owned(), "b.png".to_owned(), String::new()],
            play: side,
            result: None,
        }
    }

    fn step_until(
        w: &ChartImageWorker,
        coord: &Coordinator,
        spawner: Spawner,
        done: impl Fn(&ChartImageWorker) -> bool,
    ) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done(w) {
            assert!(Instant::now() < end, "{w:?}");
            w.step(Some((coord, spawner)), &|| false, None);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn the_worker_reads_both_images() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [640, 480], [10, 20, 30]);
        png(d.path(), "b.png", [512, 384], [40, 50, 60]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        w.attempt(want(d.path(), Some(SIDE)));
        step_until(&w, &coord, Spawner::SYSTEM, |w| {
            w.current().is_some() && w.idle()
        });
        let set = w.current().unwrap();
        assert_eq!(
            set.read(ChartImage::Stage).image.as_ref().unwrap().native(),
            [640, 480]
        );
        assert_eq!(
            set.read(ChartImage::Back).image.as_ref().unwrap().native(),
            [512, 384]
        );
        assert_eq!(w.begun(), 1);
        assert!(set.bytes() > 0);
    }

    #[test]
    fn a_retry_reads_only_what_changed() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [640, 480], [10, 20, 30]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        let ready = |w: &ChartImageWorker| w.current().is_some() && w.idle();
        w.attempt(want(d.path(), Some(SIDE)));
        step_until(&w, &coord, Spawner::SYSTEM, ready);
        let first = w.current().unwrap();
        assert!(matches!(
            first.read(ChartImage::Back).image,
            Err(Absent::Unresolved(_))
        ));
        w.attempt(want(d.path(), Some(SIDE)));
        w.step(Some((&coord, Spawner::SYSTEM)), &|| false, None);
        assert!(std::sync::Arc::ptr_eq(&w.current().unwrap(), &first));
        w.committed();
        png(d.path(), "b.png", [512, 384], [40, 50, 60]);
        w.attempt(want(d.path(), Some(SIDE)));
        assert!(w.current().is_none(), "unavailable while re-resolved");
        step_until(&w, &coord, Spawner::SYSTEM, ready);
        let second = w.current().unwrap();
        assert!(std::ptr::eq(
            first.read(ChartImage::Stage),
            second.read(ChartImage::Stage)
        ));
        assert_eq!(
            second
                .read(ChartImage::Back)
                .image
                .as_ref()
                .unwrap()
                .native(),
            [512, 384]
        );
        w.committed();
        std::thread::sleep(Duration::from_millis(20));
        png(d.path(), "s.png", [320, 240], [70, 80, 90]);
        w.attempt(want(d.path(), Some(SIDE)));
        step_until(&w, &coord, Spawner::SYSTEM, ready);
        let third = w.current().unwrap();
        assert_eq!(
            third
                .read(ChartImage::Stage)
                .image
                .as_ref()
                .unwrap()
                .native(),
            [320, 240]
        );
        assert!(std::ptr::eq(
            second.read(ChartImage::Back),
            third.read(ChartImage::Back)
        ));
        assert_eq!(w.begun(), 3);
    }

    #[test]
    fn a_refused_thread_leaves_the_images_absent() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [640, 480], [10, 20, 30]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        w.attempt(want(d.path(), Some(SIDE)));
        w.step(
            Some((&coord, Spawner::refusing_owned(&[JobKind::ChartImages]))),
            &|| false,
            None,
        );
        assert!(w.idle());
        let set = w.current().unwrap();
        assert_eq!(set.read(ChartImage::Stage).image, Err(Absent::Failed));
        assert_eq!(set.read(ChartImage::Back).image, Err(Absent::Failed));
    }

    #[test]
    fn the_next_job_waits_for_the_last_ones_thread() {
        let _serial = crate::imports::tests::serial();
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        png(a.path(), "s.png", [640, 480], [10, 20, 30]);
        png(b.path(), "s.png", [320, 240], [70, 80, 90]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        super::HOLD.store(true, std::sync::atomic::Ordering::Release);
        w.attempt(want(a.path(), Some(SIDE)));
        w.step(Some((&coord, Spawner::SYSTEM)), &|| false, None);
        assert_eq!(w.begun(), 1);
        w.forget();
        w.attempt(want(b.path(), Some(SIDE)));
        for _ in 0..20 {
            w.step(Some((&coord, Spawner::SYSTEM)), &|| false, None);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(w.begun(), 1, "B began beside A's thread");
        assert!(!w.idle());
        super::HOLD.store(false, std::sync::atomic::Ordering::Release);
        step_until(&w, &coord, Spawner::SYSTEM, |w| {
            w.current().is_some() && w.idle()
        });
        let set = w.current().unwrap();
        assert_eq!(
            set.read(ChartImage::Stage).image.as_ref().unwrap().native(),
            [320, 240]
        );
        assert_eq!(w.begun(), 2);
        let _ = Scope::Choice;
    }

    #[test]
    fn a_cancelled_job_never_settles_the_next_choice() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [640, 480], [10, 20, 30]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        super::HOLD.store(true, std::sync::atomic::Ordering::Release);
        w.renew();
        w.attempt(want(d.path(), Some(SIDE)));
        w.step(Some((&coord, Spawner::SYSTEM)), &|| false, None);
        assert_eq!(w.begun(), 1);
        coord.advance(Scope::Choice);
        w.forget();
        w.renew();
        w.attempt(want(d.path(), Some(SIDE)));
        super::HOLD.store(false, std::sync::atomic::Ordering::Release);
        step_until(&w, &coord, Spawner::SYSTEM, |w| {
            w.current().is_some() && w.idle()
        });
        let set = w.current().unwrap();
        assert_eq!(
            set.read(ChartImage::Stage)
                .image
                .as_ref()
                .map(skin_model::chart_image::Fitted::native),
            Ok([640, 480]),
            "the cancelled read settled the new choice"
        );
        assert_eq!(w.begun(), 2);
    }

    #[test]
    fn a_fit_for_a_larger_layer_is_derived_again_for_a_smaller_one() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [1_600, 1_200], [10, 20, 30]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        let ready = |w: &ChartImageWorker| w.current().is_some() && w.idle();
        w.attempt(want(d.path(), Some(4_096)));
        step_until(&w, &coord, Spawner::SYSTEM, ready);
        let large = w.current().unwrap();
        w.attempt(want(d.path(), Some(SIDE)));
        step_until(&w, &coord, Spawner::SYSTEM, ready);
        let small = w.current().unwrap();
        let fitted = small.read(ChartImage::Stage).image.as_ref().unwrap();
        assert!(
            skin_model::chart_image::ChartUv::of(fitted, ChartImage::Stage, SIDE, 0).is_some(),
            "the larger layer's read was kept: {:?}",
            fitted.padded()
        );
        assert!(!std::ptr::eq(
            large.read(ChartImage::Stage),
            small.read(ChartImage::Stage)
        ));
    }

    #[test]
    fn the_direct_launch_reads_at_once() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [640, 480], [10, 20, 30]);
        let w = ChartImageWorker::default();
        w.attempt(want(d.path(), Some(SIDE)));
        w.step(None, &|| false, None);
        assert!(w.idle());
        let set = w.current().unwrap();
        assert!(set.read(ChartImage::Stage).image.is_ok());
        let none = ChartImageWorker::default();
        none.attempt(want(d.path(), None));
        none.step(None, &|| false, None);
        assert!(none.current().is_none());
        assert_eq!(none.begun(), 1);
        assert_eq!(
            none.facts(),
            Some(skin_model::ImageFacts {
                stage: true,
                back: false
            })
        );
        let stopped = ChartImageWorker::default();
        stopped.attempt(want(d.path(), None));
        stopped.step(None, &|| true, None);
        assert_eq!(stopped.facts(), None);
    }

    fn settle_all(w: &ChartImageWorker, coord: &Coordinator) {
        step_until(w, coord, Spawner::SYSTEM, |w| {
            w.idle() && w.facts().is_some() && !w.core().needs_job()
        });
    }

    fn both(dir: &Path, play: Option<u32>, result: Option<u32>) -> Want {
        Want {
            play,
            result,
            ..want(dir, None)
        }
    }

    #[test]
    fn sources_decode_once_and_every_half_derives_from_them() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [1_600, 1_200], [10, 20, 30]);
        png(d.path(), "b.png", [512, 384], [40, 50, 60]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        w.attempt(both(d.path(), Some(2_304), Some(4_096)));
        settle_all(&w, &coord);
        assert_eq!(w.counts(), (2, 3));
        let play = w.current().unwrap();
        let result = w.current_result().unwrap();
        let content =
            |s: &super::ChartImages, which| s.read(which).image.as_ref().unwrap().content();
        assert_eq!(content(&result, ChartImage::Stage), [1_600, 1_200]);
        assert!(content(&play, ChartImage::Stage)[0] < 1_600);
        assert!(std::ptr::eq(
            play.read(ChartImage::Back),
            result.read(ChartImage::Back)
        ));
        assert_eq!(
            w.facts(),
            Some(skin_model::ImageFacts {
                stage: true,
                back: true
            })
        );
        let taken = w.take_result().unwrap();
        assert!(std::sync::Arc::ptr_eq(
            taken.half.as_ref().unwrap(),
            &result
        ));
        assert!(w.current_result().is_none());
        assert!(std::sync::Arc::ptr_eq(
            &taken.sources,
            &w.sources().unwrap()
        ));
    }

    #[test]
    fn a_want_changing_only_a_side_only_derives() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [640, 480], [10, 20, 30]);
        png(d.path(), "b.png", [512, 384], [40, 50, 60]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        w.attempt(both(d.path(), None, None));
        settle_all(&w, &coord);
        let sources = w.sources().unwrap();
        w.attempt(both(d.path(), Some(2_304), None));
        settle_all(&w, &coord);
        let play = w.current().unwrap();
        let (_, der) = w.counts();
        w.attempt(both(d.path(), Some(2_304), Some(4_096)));
        settle_all(&w, &coord);
        assert_eq!(w.counts().0, 2, "decoded at the choice only");
        assert_eq!(w.counts().1, der, "640×480 fits both slots: shared");
        assert!(std::sync::Arc::ptr_eq(&w.sources().unwrap(), &sources));
        assert!(std::sync::Arc::ptr_eq(&w.current().unwrap(), &play));
        assert!(w.current_result().is_some());
        assert_eq!(w.begun(), 3);
    }

    #[test]
    fn a_stale_jobs_output_is_never_adopted() {
        let _serial = crate::imports::tests::serial();
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        png(a.path(), "s.png", [640, 480], [10, 20, 30]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        super::HOLD.store(true, std::sync::atomic::Ordering::Release);
        w.attempt(want(a.path(), Some(SIDE)));
        w.step(Some((&coord, Spawner::SYSTEM)), &|| false, None);
        w.attempt(want(b.path(), Some(SIDE)));
        super::HOLD.store(false, std::sync::atomic::Ordering::Release);
        settle_all(&w, &coord);
        assert_eq!(
            w.facts(),
            Some(skin_model::ImageFacts {
                stage: false,
                back: false
            }),
            "the job's output adopted for B"
        );
        assert!(w.current().unwrap().read(ChartImage::Stage).image.is_err());
        assert_eq!(w.begun(), 2);
    }

    #[test]
    fn a_failed_job_resolves_the_facts_absent() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [640, 480], [10, 20, 30]);
        let coord = Coordinator::new(CAPS);
        let none = Some(skin_model::ImageFacts::default());
        let w = ChartImageWorker::default();
        super::PANIC.store(true, std::sync::atomic::Ordering::Release);
        w.attempt(both(d.path(), Some(SIDE), Some(4_096)));
        settle_all(&w, &coord);
        assert_eq!(w.facts(), none);
        assert_eq!(
            w.current_result().unwrap().read(ChartImage::Stage).image,
            Err(Absent::Failed)
        );
        let w = ChartImageWorker::default();
        w.attempt(both(d.path(), Some(SIDE), Some(4_096)));
        w.step(
            Some((&coord, Spawner::refusing_owned(&[JobKind::ChartImages]))),
            &|| false,
            None,
        );
        assert_eq!(w.facts(), none);
        assert!(w.current().is_some() && w.current_result().is_some());
    }

    #[test]
    fn a_failed_derivation_keeps_the_resolved_sources() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [640, 480], [10, 20, 30]);
        let coord = Coordinator::new(CAPS);
        let resolved = Some(skin_model::ImageFacts {
            stage: true,
            back: false,
        });
        for refuse in [false, true] {
            let w = ChartImageWorker::default();
            w.attempt(both(d.path(), Some(SIDE), None));
            settle_all(&w, &coord);
            let (sources, play) = (w.sources().unwrap(), w.current().unwrap());
            assert_eq!(w.facts(), resolved);
            w.attempt(both(d.path(), Some(SIDE), Some(4_096)));
            if refuse {
                w.step(
                    Some((&coord, Spawner::refusing_owned(&[JobKind::ChartImages]))),
                    &|| false,
                    None,
                );
            } else {
                super::PANIC.store(true, std::sync::atomic::Ordering::Release);
                settle_all(&w, &coord);
            }
            assert_eq!(w.facts(), resolved, "refused {refuse}: the facts changed");
            assert!(std::sync::Arc::ptr_eq(&w.sources().unwrap(), &sources));
            assert!(std::sync::Arc::ptr_eq(&w.current().unwrap(), &play));
            assert_eq!(
                w.current_result().unwrap().read(ChartImage::Stage).image,
                Err(Absent::Failed)
            );
            assert!(w.take_result().unwrap().sources.facts().stage);
        }
    }

    #[test]
    fn the_end_leaves_a_job_ignoring_its_cancel() {
        let _serial = crate::imports::tests::serial();
        struct LetGo;
        impl Drop for LetGo {
            fn drop(&mut self) {
                super::HOLD_HARD.store(false, std::sync::atomic::Ordering::Release);
            }
        }
        let _let_go = LetGo;
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [640, 480], [10, 20, 30]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        super::HOLD_HARD.store(true, std::sync::atomic::Ordering::Release);
        w.attempt(want(d.path(), Some(SIDE)));
        w.step(Some((&coord, Spawner::SYSTEM)), &|| false, None);
        assert!(!w.idle());
        let end = Instant::now() + Duration::from_secs(10);
        while !super::HELD_HARD.load(std::sync::atomic::Ordering::Acquire) {
            assert!(Instant::now() < end, "the read never began");
            std::thread::sleep(Duration::from_millis(1));
        }
        coord.advance(Scope::Choice);
        let began = Instant::now();
        w.end();
        let took = began.elapsed();
        assert!(
            took >= super::STOP_WAIT && took < super::STOP_WAIT + Duration::from_secs(1),
            "{took:?}"
        );
        assert_eq!(w.ended_jobs(), (1, 1), "the job left to the process");
        assert!(w.idle());
        assert_eq!(w.retained(), 0);
        let jobs = w.begun();
        w.attempt(want(d.path(), Some(SIDE)));
        w.step(Some((&coord, Spawner::SYSTEM)), &|| false, None);
        w.service();
        assert_eq!(w.begun(), jobs, "a job began after the end");
    }

    #[test]
    fn a_failed_fit_is_derived_again_in_the_next_generation() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [640, 480], [10, 20, 30]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        w.attempt(both(d.path(), Some(SIDE), None));
        settle_all(&w, &coord);
        let sources = w.sources().unwrap();
        w.attempt(both(d.path(), Some(SIDE), Some(4_096)));
        w.step(
            Some((&coord, Spawner::refusing_owned(&[JobKind::ChartImages]))),
            &|| false,
            None,
        );
        assert_eq!(
            w.current_result().unwrap().read(ChartImage::Stage).image,
            Err(Absent::Failed)
        );
        w.committed();
        w.renew();
        w.attempt(both(d.path(), Some(SIDE), Some(4_096)));
        let decodes = w.counts().0;
        settle_all(&w, &coord);
        let half = w.current_result().unwrap();
        assert_eq!(
            half.read(ChartImage::Stage)
                .image
                .as_ref()
                .map(skin_model::chart_image::Fitted::content),
            Ok([640, 480]),
            "the failed fit carried forward"
        );
        assert!(std::ptr::eq(
            w.sources().unwrap().read(ChartImage::Stage),
            sources.read(ChartImage::Stage)
        ));
        assert_eq!(w.counts().0, decodes, "decoded again");
    }

    #[test]
    fn failed_sources_and_derivations_are_never_kept() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [640, 480], [10, 20, 30]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        super::PANIC.store(true, std::sync::atomic::Ordering::Release);
        w.attempt(both(d.path(), None, None));
        settle_all(&w, &coord);
        assert_eq!(w.facts(), Some(skin_model::ImageFacts::default()));
        w.committed();
        w.renew();
        w.attempt(both(d.path(), None, None));
        settle_all(&w, &coord);
        assert_eq!(
            w.facts(),
            Some(skin_model::ImageFacts {
                stage: true,
                back: false
            }),
            "the failed sources kept"
        );
        let sources = w.sources().unwrap();
        assert!(super::derive_set(&sources, 4_096, &|| true).is_none());
        assert!(super::derive_set(&sources, 4_096, &|| false).is_some());
    }

    #[test]
    fn nothing_begins_after_the_end() {
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [640, 480], [10, 20, 30]);
        let coord = Coordinator::new(CAPS);
        let w = ChartImageWorker::default();
        w.attempt(want(d.path(), Some(SIDE)));
        settle_all(&w, &coord);
        assert!(w.retained() > 0);
        super::HOLD.store(true, std::sync::atomic::Ordering::Release);
        w.renew();
        w.attempt(want(d.path(), Some(SIDE)));
        w.step(Some((&coord, Spawner::SYSTEM)), &|| false, None);
        assert!(!w.idle());
        coord.advance(Scope::Choice);
        let began = Instant::now();
        w.end();
        assert!(began.elapsed() < super::STOP_WAIT + Duration::from_secs(1));
        assert_eq!(w.ended_jobs(), (1, 0), "the cancelled job joined");
        assert!(w.idle());
        assert_eq!(w.retained(), 0);
        super::HOLD.store(false, std::sync::atomic::Ordering::Release);
        let jobs = w.begun();
        w.attempt(want(d.path(), Some(SIDE)));
        for _ in 0..10 {
            w.step(Some((&coord, Spawner::SYSTEM)), &|| false, None);
            w.service();
        }
        w.step(None, &|| false, None);
        assert_eq!(w.begun(), jobs, "a job began after the end");
        assert_eq!(w.facts(), None);
    }

    #[test]
    fn a_fill_cell_is_filled_on_each_axis() {
        use skin_model::chart_image::{ChartCells, Slot};
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [1_920, 1_080], [10, 20, 30]);
        let id = super::CursorId {
            dir: d.path().to_path_buf(),
            names: [
                library::Name::Named("s.png".to_owned()),
                library::Name::None,
            ],
        };
        let content = |fills| {
            let cells = ChartCells {
                stage: Slot::new([448, 320]),
                stage_fills: fills,
                ..ChartCells::NONE
            };
            let set = super::read_row(&id, cells, &|| false);
            let fit = set.read(ChartImage::Stage).image.as_ref().unwrap();
            assert_eq!(fit.native(), [1_920, 1_080]);
            fit.content()
        };
        assert_eq!(content(true), [432, 304]);
        assert_eq!(content(false), [432, 243]);
    }

    #[test]
    fn a_row_read_cancelled_between_its_images_reads_no_more() {
        use std::sync::atomic::Ordering;

        use skin_model::chart_image::{ChartCells, Slot};
        let _serial = crate::imports::tests::serial();
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [64, 48], [10, 20, 30]);
        png(d.path(), "n.png", [30, 8], [10, 20, 30]);
        let id = super::CursorId {
            dir: d.path().to_path_buf(),
            names: [
                library::Name::Named("s.png".to_owned()),
                library::Name::Named("n.png".to_owned()),
            ],
        };
        let cells = ChartCells {
            stage: Slot::new([64, 48]),
            banner: Slot::new([30, 8]),
            ..ChartCells::NONE
        };
        let start = super::FS_READS.load(Ordering::Relaxed);
        let set = super::read_row(&id, cells, &|| {
            super::FS_READS.load(Ordering::Relaxed) >= start + 2
        });
        assert_eq!(
            super::FS_READS.load(Ordering::Relaxed) - start,
            2,
            "the banner was resolved after the cancel"
        );
        for which in [ChartImage::Stage, ChartImage::Banner] {
            assert!(matches!(
                set.read(which).image,
                Err(super::Absent::Cancelled)
            ));
        }
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_row_read_peaks_within_the_left_behind_bound_alloc() {
        use skin_model::chart_image::{ChartCells, Slot};
        let d = tempfile::tempdir().unwrap();
        png(d.path(), "s.png", [2_048, 2_048], [10, 20, 30]);
        {
            let file = std::fs::File::create(d.path().join("n.png")).unwrap();
            let mut e = png::Encoder::new(std::io::BufWriter::new(file), 4_096, 3_072);
            e.set_color(png::ColorType::Rgba);
            e.set_depth(png::BitDepth::Sixteen);
            let texels = [1, 2, 3, 4, 5, 6, 255, 255].repeat(4_096 * 3_072);
            e.write_header().unwrap().write_image_data(&texels).unwrap();
        }
        let id = super::CursorId {
            dir: d.path().to_path_buf(),
            names: [
                library::Name::Named("s.png".to_owned()),
                library::Name::Named("n.png".to_owned()),
            ],
        };
        let cells = ChartCells {
            stage: Slot::new([2_048, 2_048]),
            banner: Slot::new([512, 128]),
            ..ChartCells::NONE
        };
        crate::alloc_count::reset_peak();
        let set = super::read_row(&id, cells, &|| false);
        let peak = crate::alloc_count::peak_bytes();
        let stage = set.read(ChartImage::Stage).image.as_ref().unwrap();
        let banner = set.read(ChartImage::Banner).image.as_ref().unwrap();
        assert_eq!(banner.native(), [4_096, 3_072]);
        let fit: u64 = stage
            .levels()
            .iter()
            .map(|l| u64::try_from(l.len()).unwrap())
            .sum();
        assert!(fit > 16 << 20, "{fit}");
        let converting = (8 + 4) * (12_u64 << 20);
        assert!(
            peak >= fit + converting,
            "not the combined peak: {peak} < {fit} + {converting}"
        );
        assert!(
            peak <= super::LEFT_BEHIND_BYTES,
            "{peak} > {}",
            super::LEFT_BEHIND_BYTES
        );
    }
}
