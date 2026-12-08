use std::any::Any;
use std::collections::HashMap;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};
use std::time::Duration;

use bms_model::Speed;

mod owned;
mod scoped;

pub use owned::{Handed, OwnedJob, Promotion, Settled, Waited, WorkerLease, WorkerLeases};
pub use scoped::{Failure, Joined, LoadFailure, ScopedJob, Spawner};

pub const FOREGROUND_PERMITS: usize = 4;
pub const SPECULATIVE_MAX: usize = 2;
pub const SPECULATIVE_DEFAULT: usize = 1;
pub const RESERVED_CORES: usize = 2;
pub const AUTO_MIN_CORES: usize = 4;
pub const AUTO_MIN_MEMORY: u64 = 8 << 30;

const PERMIT_SLICE: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    Maintenance,
    Foreground,
    Speculative,
}

impl Class {
    const fn index(self) -> usize {
        match self {
            Self::Maintenance => 0,
            Self::Foreground => 1,
            Self::Speculative => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub foreground: usize,
    pub speculative: usize,
}

impl Caps {
    #[must_use]
    pub const fn for_machine(setting: usize, cores: usize) -> Self {
        let mut speculative = cores.saturating_sub(RESERVED_CORES);
        if setting < speculative {
            speculative = setting;
        }
        if SPECULATIVE_MAX < speculative {
            speculative = SPECULATIVE_MAX;
        }
        Self {
            foreground: FOREGROUND_PERMITS,
            speculative,
        }
    }

    #[must_use]
    pub fn from_setting(speculation: Option<bool>, cores: usize, memory: Option<u64>) -> Self {
        let on = speculation.unwrap_or_else(|| {
            cores >= AUTO_MIN_CORES && memory.is_some_and(|m| m >= AUTO_MIN_MEMORY)
        });
        Self::for_machine(if on { SPECULATIVE_DEFAULT } else { 0 }, cores)
    }

    const fn of(self, class: Class) -> Option<usize> {
        match class {
            Class::Maintenance => None,
            Class::Foreground => Some(self.foreground),
            Class::Speculative => Some(self.speculative),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    Folder,
    Cursor,
    Choice,
}

impl Scope {
    const fn index(self) -> usize {
        match self {
            Self::Folder => 0,
            Self::Cursor => 1,
            Self::Choice => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Generation(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Subscriber {
    pub scope: Scope,
    pub generation: Generation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobKind {
    Loudness,
    Ingest,
    Bank,
    Measure,
    ChartImages,
    ChartImageFill,
    ChartCheck,
    BgaImages,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct JobKey {
    pub kind: JobKind,
    pub path: PathBuf,
    pub speed: Speed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobPanic(pub String);

impl JobPanic {
    #[must_use]
    pub fn of(payload: &(dyn Any + Send)) -> Self {
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic without a message".to_owned());
        Self(message)
    }
}

impl std::fmt::Display for JobPanic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome<T> {
    Done(T),
    Cancelled,
    Panicked(JobPanic),
}

pub fn catch<T>(work: impl FnOnce() -> T) -> Result<T, JobPanic> {
    panic::catch_unwind(AssertUnwindSafe(work)).map_err(|payload| panic_of(&*payload))
}

fn panic_of(payload: &(dyn Any + Send)) -> JobPanic {
    JobPanic::of(payload)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    Foreground,
    Speculative,
}

impl Owner {
    const fn of(class: Class) -> Self {
        match class {
            Class::Foreground => Self::Foreground,
            Class::Maintenance | Class::Speculative => Self::Speculative,
        }
    }
}

#[cfg(feature = "dev-tools")]
static JOB_OBSERVER: std::sync::OnceLock<fn(JobKind, bool)> = std::sync::OnceLock::new();

#[cfg(feature = "dev-tools")]
pub fn observe_jobs(f: fn(JobKind, bool)) {
    let _ = JOB_OBSERVER.set(f);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed<T> {
    pub outcome: Outcome<T>,
    pub owner: Owner,
    pub responsible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cancel {
    No,
    Requested,
    Observed,
}

struct Job {
    key: Option<JobKey>,
    subscribers: Vec<(u64, Subscriber)>,
    cancel: Cancel,
    base: Class,
    promoted: bool,
    owner: Owner,
    responsible: bool,
    owned: bool,
    slot: Option<Arc<dyn Any + Send + Sync>>,
    holds: Option<Class>,
    revoked: bool,
    #[cfg(any(test, feature = "dev-tools"))]
    wait: Option<Class>,
    #[cfg(any(test, feature = "dev-tools"))]
    retry: bool,
}

#[cfg(any(test, feature = "dev-tools"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermitEvent {
    Take,
    Free,
    Wait,
    Rewait,
    Retry,
    Unwait,
}

#[cfg(any(test, feature = "dev-tools"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PermitChange {
    pub event: PermitEvent,
    pub task: u64,
    pub class: Class,
    pub count: usize,
    pub cap: Option<usize>,
}

#[cfg(any(test, feature = "dev-tools"))]
pub type PermitObserver = Arc<dyn Fn(PermitChange) + Send + Sync>;

impl Job {
    const fn want(&self) -> Class {
        if self.promoted {
            Class::Foreground
        } else {
            self.base
        }
    }
}

struct State {
    #[cfg(any(test, feature = "dev-tools"))]
    observer: Option<(PermitObserver, Caps)>,
    held: [usize; 3],
    generations: [u64; 3],
    next_id: u64,
    jobs: HashMap<u64, Job>,
    keys: HashMap<JobKey, u64>,
}

impl State {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn take_permit(&mut self, caps: Caps, class: Class, task: u64) -> bool {
        let Some(held) = self.held.get_mut(class.index()) else {
            return false;
        };
        if caps.of(class).is_some_and(|cap| *held >= cap) {
            return false;
        }
        *held += 1;
        #[cfg(any(test, feature = "dev-tools"))]
        self.tell(PermitEvent::Take, task, class);
        #[cfg(not(any(test, feature = "dev-tools")))]
        let _ = task;
        true
    }

    fn give_permit(&mut self, class: Class, task: u64) {
        if let Some(held) = self.held.get_mut(class.index()) {
            *held = held.saturating_sub(1);
        }
        #[cfg(any(test, feature = "dev-tools"))]
        self.tell(PermitEvent::Free, task, class);
        #[cfg(not(any(test, feature = "dev-tools")))]
        let _ = task;
    }

    #[cfg(any(test, feature = "dev-tools"))]
    fn tell(&self, event: PermitEvent, task: u64, class: Class) {
        if let Some((observer, caps)) = &self.observer {
            observer(PermitChange {
                event,
                task,
                class,
                count: self.held.get(class.index()).copied().unwrap_or(0),
                cap: caps.of(class),
            });
        }
    }

    #[cfg(any(test, feature = "dev-tools"))]
    fn begin_wait(&mut self, id: u64, class: Class) {
        let open = self.jobs.get_mut(&id).is_some_and(|job| {
            let open = job.wait.is_none();
            job.wait = Some(class);
            open
        });
        if open {
            self.tell(PermitEvent::Wait, id, class);
        }
    }

    #[cfg(any(test, feature = "dev-tools"))]
    fn try_mark(&mut self, id: u64, class: Class) {
        if self
            .jobs
            .get_mut(&id)
            .is_some_and(|job| std::mem::take(&mut job.retry))
        {
            self.tell(PermitEvent::Retry, id, class);
        }
    }

    #[cfg(any(test, feature = "dev-tools"))]
    fn end_wait(&mut self, id: u64, took: bool) {
        let Some(job) = self.jobs.get_mut(&id) else {
            return;
        };
        job.retry = false;
        if let Some(class) = job.wait.take()
            && !took
        {
            self.tell(PermitEvent::Unwait, id, class);
        }
    }

    fn decide(&mut self, id: u64) {
        let generations = self.generations;
        let Some(job) = self.jobs.get_mut(&id) else {
            return;
        };
        if job.key.is_none() && job.subscribers.is_empty() {
            return;
        }
        let current = job
            .subscribers
            .iter()
            .any(|(_, s)| generations.get(s.scope.index()) == Some(&s.generation.0));
        job.cancel = match (job.cancel, current) {
            (Cancel::No, false) => Cancel::Requested,
            (Cancel::Requested, true) if !job.owned => Cancel::No,
            (cancel, _) => cancel,
        };
    }

    fn observe(&mut self, id: u64) -> bool {
        let cancel = self.jobs.get(&id).map_or(Cancel::No, |job| job.cancel);
        if cancel == Cancel::No {
            return false;
        }
        self.terminate(id);
        true
    }

    fn terminate(&mut self, id: u64) {
        let Some(job) = self.jobs.get_mut(&id) else {
            return;
        };
        job.cancel = Cancel::Observed;
        if let Some(key) = job.key.take()
            && self.keys.get(&key) == Some(&id)
        {
            self.keys.remove(&key);
        }
    }

    fn finish(&mut self, id: u64) -> Option<Job> {
        let job = self.jobs.remove(&id)?;
        if let Some(key) = &job.key
            && self.keys.get(key) == Some(&id)
        {
            self.keys.remove(key);
        }
        Some(job)
    }

    fn set_promoted(&mut self, id: u64, promoted: bool) {
        let Some(job) = self.jobs.get_mut(&id) else {
            return;
        };
        #[cfg(any(test, feature = "dev-tools"))]
        let before = job.want();
        job.promoted = promoted;
        #[cfg(any(test, feature = "dev-tools"))]
        {
            let after = job.want();
            if job.wait.is_some() && after != before {
                job.wait = Some(after);
                job.retry = true;
                self.tell(PermitEvent::Rewait, id, after);
            }
        }
    }
}

struct Slot<T> {
    published: Mutex<Option<Arc<Observed<T>>>>,
}

impl<T> Slot<T> {
    const fn new() -> Self {
        Self {
            published: Mutex::new(None),
        }
    }

    fn record(&self) -> Option<Arc<Observed<T>>> {
        self.published
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

struct Shared {
    caps: Caps,
    state: Mutex<State>,
    changed: Condvar,
    #[cfg(test)]
    unsettled: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    cuts: Mutex<Cuts>,
    #[cfg(any(test, feature = "dev-tools"))]
    before_move: Mutex<Option<MoveHook>>,
}

#[cfg(any(test, feature = "dev-tools"))]
type MoveHook = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
#[derive(Default)]
struct Cuts {
    before_finish: Option<Arc<Gate>>,
    in_finish: Option<Arc<Gate>>,
    admission: Option<Arc<Gate>>,
    retry: Option<Arc<Gate>>,
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct Gate {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}

#[cfg(test)]
impl Gate {
    pub(crate) fn pass(&self) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.0 = true;
        self.changed.notify_all();
        while !s.1 {
            s = self.changed.wait(s).unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub(crate) fn arrive(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).0 = true;
        self.changed.notify_all();
    }

    pub(crate) fn reached(&self, timeout: Duration) -> bool {
        let s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (s, _) = self
            .changed
            .wait_timeout_while(s, timeout, |s| !s.0)
            .unwrap_or_else(PoisonError::into_inner);
        s.0
    }

    pub(crate) fn open(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).1 = true;
        self.changed.notify_all();
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let out = f(&mut self.lock());
        self.changed.notify_all();
        out
    }
}

#[derive(Clone)]
pub struct Coordinator {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Coordinator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.shared.lock();
        f.debug_struct("Coordinator")
            .field("caps", &self.shared.caps)
            .field("held", &state.held)
            .field("generations", &state.generations)
            .field("jobs", &state.jobs.len())
            .finish_non_exhaustive()
    }
}

impl Coordinator {
    #[must_use]
    pub fn new(caps: Caps) -> Self {
        Self {
            shared: Arc::new(Shared {
                caps,
                state: Mutex::new(State {
                    #[cfg(any(test, feature = "dev-tools"))]
                    observer: None,
                    held: [0; 3],
                    generations: [0; 3],
                    next_id: 0,
                    jobs: HashMap::new(),
                    keys: HashMap::new(),
                }),
                changed: Condvar::new(),
                #[cfg(test)]
                unsettled: std::sync::atomic::AtomicUsize::new(0),
                #[cfg(test)]
                cuts: Mutex::new(Cuts::default()),
                #[cfg(any(test, feature = "dev-tools"))]
                before_move: Mutex::new(None),
            }),
        }
    }

    #[cfg(any(test, feature = "dev-tools"))]
    #[doc(hidden)]
    pub fn before_move(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self
            .shared
            .before_move
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(hook));
    }

    #[cfg(test)]
    pub(crate) fn cut_admission(&self) -> Arc<Gate> {
        let gate = Arc::new(Gate::default());
        self.shared
            .cuts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .admission = Some(Arc::clone(&gate));
        gate
    }

    #[cfg(test)]
    pub(crate) fn cut_retry(&self) -> Arc<Gate> {
        let gate = Arc::new(Gate::default());
        self.shared
            .cuts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retry = Some(Arc::clone(&gate));
        gate
    }

    #[cfg(any(test, feature = "dev-tools"))]
    #[doc(hidden)]
    pub fn observe_permits(&self, observer: PermitObserver) {
        self.shared.lock().observer = Some((observer, self.shared.caps));
    }

    #[cfg(test)]
    pub(crate) fn cut(&self, in_finish: bool) -> Arc<Gate> {
        let gate = Arc::new(Gate::default());
        let mut cuts = self
            .shared
            .cuts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if in_finish {
            cuts.in_finish = Some(Arc::clone(&gate));
        } else {
            cuts.before_finish = Some(Arc::clone(&gate));
        }
        gate
    }

    #[cfg(test)]
    pub(crate) fn state_free(&self) -> bool {
        !matches!(
            self.shared.state.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        )
    }

    #[cfg(test)]
    pub(crate) fn unsettled_drops(&self) -> usize {
        self.shared
            .unsettled
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    #[must_use]
    pub fn caps(&self) -> Caps {
        self.shared.caps
    }

    #[must_use]
    pub fn held(&self, class: Class) -> usize {
        self.shared
            .lock()
            .held
            .get(class.index())
            .copied()
            .unwrap_or(0)
    }

    #[must_use]
    pub fn try_lease(&self, class: Class) -> Option<Lease> {
        self.shared
            .lock()
            .take_permit(self.shared.caps, class, 0)
            .then(|| Lease {
                shared: Arc::clone(&self.shared),
                class,
                job: None,
            })
    }

    pub fn lease(&self, class: Class, give_up: &dyn Fn() -> bool) -> Option<Lease> {
        if self.shared.caps.of(class) == Some(0) {
            return None;
        }
        loop {
            if give_up() {
                return None;
            }
            let mut state = self.shared.lock();
            if state.take_permit(self.shared.caps, class, 0) {
                return Some(Lease {
                    shared: Arc::clone(&self.shared),
                    class,
                    job: None,
                });
            }
            drop(
                self.shared
                    .changed
                    .wait_timeout(state, PERMIT_SLICE)
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
    }

    #[must_use]
    pub fn current(&self, scope: Scope) -> Generation {
        Generation(
            self.shared
                .lock()
                .generations
                .get(scope.index())
                .copied()
                .unwrap_or(0),
        )
    }

    #[must_use]
    pub fn subscriber(&self, scope: Scope) -> Subscriber {
        Subscriber {
            scope,
            generation: self.current(scope),
        }
    }

    pub fn advance(&self, scope: Scope) -> Generation {
        self.shared.update(|state| {
            if let Some(g) = state.generations.get_mut(scope.index()) {
                *g += 1;
            }
            let ids: Vec<u64> = state.jobs.keys().copied().collect();
            for id in ids {
                state.decide(id);
            }
            Generation(state.generations.get(scope.index()).copied().unwrap_or(0))
        })
    }

    #[must_use]
    pub fn begin<T: Clone + Send + Sync + 'static>(
        &self,
        key: JobKey,
        class: Class,
        subscriber: Subscriber,
    ) -> (Handle<T>, Option<Runner<T>>) {
        let mut state = self.shared.lock();
        let sub = state.next_id();
        let joined = state.keys.get(&key).copied().and_then(|id| {
            let job = state.jobs.get_mut(&id).filter(|job| !job.owned)?;
            let slot = Arc::clone(job.slot.as_ref()?).downcast::<Slot<T>>().ok()?;
            job.subscribers.push((sub, subscriber));
            Some((id, slot))
        });
        let (id, slot, runner) = if let Some((id, slot)) = joined {
            (id, slot, false)
        } else {
            let id = state.next_id();
            let slot = Arc::new(Slot::new());
            let any_slot: Arc<dyn Any + Send + Sync> = Arc::clone(&slot) as _;
            state.jobs.insert(
                id,
                Job {
                    key: Some(key.clone()),
                    subscribers: vec![(sub, subscriber)],
                    cancel: Cancel::No,
                    base: class,
                    promoted: false,
                    owner: Owner::of(class),
                    responsible: false,
                    owned: false,
                    slot: Some(any_slot),
                    holds: None,
                    revoked: false,
                    #[cfg(any(test, feature = "dev-tools"))]
                    wait: None,
                    #[cfg(any(test, feature = "dev-tools"))]
                    retry: false,
                },
            );
            state.keys.insert(key, id);
            (id, slot, true)
        };
        state.decide(id);
        drop(state);
        self.shared.changed.notify_all();
        let handle = Handle {
            shared: Arc::clone(&self.shared),
            job: id,
            sub,
            subscriber,
            slot: Arc::clone(&slot),
        };
        let runner = runner.then(|| Runner {
            coord: self.clone(),
            id,
            base: class,
            mode: class,
            slot: Some(slot),
            done: false,
        });
        (handle, runner)
    }

    #[must_use]
    pub fn task<T>(&self, class: Class) -> Runner<T> {
        let id = self.shared.update(|state| {
            let id = state.next_id();
            state.jobs.insert(
                id,
                Job {
                    key: None,
                    subscribers: Vec::new(),
                    cancel: Cancel::No,
                    base: class,
                    promoted: false,
                    owner: Owner::of(class),
                    responsible: false,
                    owned: false,
                    slot: None,
                    holds: None,
                    revoked: false,
                    #[cfg(any(test, feature = "dev-tools"))]
                    wait: None,
                    #[cfg(any(test, feature = "dev-tools"))]
                    retry: false,
                },
            );
            id
        });
        Runner {
            coord: self.clone(),
            id,
            base: class,
            mode: class,
            slot: None,
            done: false,
        }
    }

    #[must_use]
    pub fn take<T: Clone>(&self, handle: &Handle<T>) -> Taken<T> {
        if self.current(handle.subscriber.scope) != handle.subscriber.generation {
            return Taken::Stale;
        }
        handle
            .slot
            .record()
            .map_or(Taken::Pending, |r| Taken::Ready(r.outcome.clone()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Taken<T> {
    Pending,
    Ready(Outcome<T>),
    Stale,
}

pub struct Lease {
    shared: Arc<Shared>,
    class: Class,
    job: Option<u64>,
}

impl std::fmt::Debug for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lease")
            .field("class", &self.class)
            .finish_non_exhaustive()
    }
}

impl Lease {
    #[must_use]
    pub const fn class(&self) -> Class {
        self.class
    }

    pub fn move_to(&mut self, class: Class) -> bool {
        if self.class == class {
            return true;
        }
        let (from, job) = (self.class, self.job);
        let moved = self.shared.update(|state| {
            if job
                .and_then(|id| state.jobs.get(&id))
                .is_some_and(|j| j.revoked || j.want() != class)
            {
                return false;
            }
            let task = job.unwrap_or(0);
            let moved = state.take_permit(self.shared.caps, class, task);
            if moved {
                state.give_permit(from, task);
                if let Some(j) = job.and_then(|id| state.jobs.get_mut(&id)) {
                    j.holds = Some(class);
                }
            }
            moved
        });
        if moved {
            self.class = class;
        }
        moved
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let (class, job) = (self.class, self.job);
        self.shared.update(|state| {
            if let Some(j) = job.and_then(|id| state.jobs.get_mut(&id)) {
                j.holds = None;
                if std::mem::take(&mut j.revoked) {
                    return;
                }
            }
            state.give_permit(class, job.unwrap_or(0));
        });
    }
}

pub struct Handle<T> {
    shared: Arc<Shared>,
    job: u64,
    sub: u64,
    subscriber: Subscriber,
    slot: Arc<Slot<T>>,
}

impl<T> std::fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handle")
            .field("job", &self.job)
            .field("subscriber", &self.subscriber)
            .finish_non_exhaustive()
    }
}

impl<T> Handle<T> {
    #[must_use]
    pub const fn subscriber(&self) -> Subscriber {
        self.subscriber
    }

    pub fn promote(&self) {
        self.shared
            .update(|state| state.set_promoted(self.job, true));
    }

    pub fn demote(&self) {
        self.shared
            .update(|state| state.set_promoted(self.job, false));
    }
}

impl<T> Drop for Handle<T> {
    fn drop(&mut self) {
        let (job, sub) = (self.job, self.sub);
        self.shared.update(|state| {
            if let Some(entry) = state.jobs.get_mut(&job) {
                entry.subscribers.retain(|(id, _)| *id != sub);
                state.decide(job);
            }
        });
    }
}

#[derive(Clone)]
pub struct Promoter {
    shared: Arc<Shared>,
    job: u64,
}

impl std::fmt::Debug for Promoter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Promoter")
            .field("job", &self.job)
            .finish_non_exhaustive()
    }
}

impl Promoter {
    pub fn promote(&self) {
        self.shared
            .update(|state| state.set_promoted(self.job, true));
    }

    pub fn demote(&self) {
        self.shared
            .update(|state| state.set_promoted(self.job, false));
    }

    pub fn revoke(&self) {
        self.shared.update(|state| {
            state.set_promoted(self.job, false);
            let Some(job) = state.jobs.get_mut(&self.job) else {
                return;
            };
            let revoke = job.holds == Some(Class::Foreground)
                && job.base != Class::Foreground
                && !job.revoked;
            if revoke {
                job.revoked = true;
                state.give_permit(Class::Foreground, self.job);
            }
        });
    }
}

pub struct Runner<T> {
    coord: Coordinator,
    id: u64,
    base: Class,
    mode: Class,
    slot: Option<Arc<Slot<T>>>,
    done: bool,
}

impl<T> std::fmt::Debug for Runner<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runner")
            .field("id", &self.id)
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl<T> Runner<T> {
    #[must_use]
    pub const fn on_new_thread(mut self) -> Self {
        self.mode = Class::Foreground;
        self
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn task_id(&self) -> u64 {
        self.id
    }

    #[must_use]
    pub fn promoter(&self) -> Promoter {
        Promoter {
            shared: Arc::clone(&self.coord.shared),
            job: self.id,
        }
    }

    pub fn run(
        mut self,
        stop: &(dyn Fn() -> bool + Sync),
        on_class: &(dyn Fn(Class) + Sync),
        work: impl FnOnce(&Ctx<'_>) -> T,
    ) -> Outcome<T>
    where
        T: Clone,
    {
        let computed = self.compute(stop, on_class, work);
        match self.finish(computed) {
            Final::Kept(outcome) => outcome,
            Final::Published(record) => record.outcome.clone(),
        }
    }

    fn compute(
        &self,
        stop: &(dyn Fn() -> bool + Sync),
        on_class: &(dyn Fn(Class) + Sync),
        work: impl FnOnce(&Ctx<'_>) -> T,
    ) -> Computed<T> {
        let ctx = Ctx {
            shared: &self.coord.shared,
            id: self.id,
            base: self.base,
            stop,
            on_class,
            thread: thread::current().id(),
            lease: Mutex::new(None),
            mode: Mutex::new(self.mode),
            fault: Mutex::new(None),
        };
        #[cfg(feature = "dev-tools")]
        let kind = self
            .coord
            .shared
            .lock()
            .jobs
            .get(&self.id)
            .and_then(|j| j.key.as_ref().map(|k| k.kind));
        let computed = catch(|| {
            ctx.admit().then(|| {
                #[cfg(feature = "dev-tools")]
                if let (Some(f), Some(kind)) = (JOB_OBSERVER.get(), kind) {
                    f(kind, true);
                }
                let value = work(&ctx);
                #[cfg(feature = "dev-tools")]
                if let (Some(f), Some(kind)) = (JOB_OBSERVER.get(), kind) {
                    f(kind, false);
                }
                value
            })
        });
        let fault = ctx
            .fault
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(ctx);
        match (computed, fault) {
            (Err(panic), _) | (Ok(_), Some(panic)) => Computed::Panicked(panic),
            (Ok(None), None) => Computed::Stopped,
            (Ok(Some(value)), None) => Computed::Value(value),
        }
    }

    fn finish(&mut self, computed: Computed<T>) -> Final<T> {
        self.done = true;
        let id = self.id;
        #[cfg(test)]
        let cut = |in_finish: bool| {
            let cuts = self
                .coord
                .shared
                .cuts
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if in_finish {
                cuts.in_finish.clone()
            } else {
                cuts.before_finish.clone()
            }
        };
        #[cfg(test)]
        if let Some(gate) = cut(false) {
            gate.pass();
        }
        let mut state = self.coord.shared.lock();
        let cancelled = state.observe(id);
        let removed = state.finish(id);
        let (owner, responsible) = removed
            .as_ref()
            .map_or((Owner::of(self.base), false), |j| (j.owner, j.responsible));
        let (outcome, discarded) = match computed {
            Computed::Panicked(panic) => (Outcome::Panicked(panic), None),
            Computed::Stopped => (Outcome::Cancelled, None),
            Computed::Value(value) if cancelled => (Outcome::Cancelled, Some(value)),
            Computed::Value(value) => (Outcome::Done(value), None),
        };
        #[cfg(test)]
        if let Some(gate) = cut(true) {
            gate.pass();
        }
        let left = match &self.slot {
            Some(slot) => {
                let record = Arc::new(Observed {
                    outcome,
                    owner,
                    responsible,
                });
                *slot
                    .published
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&record));
                Final::Published(record)
            }
            None => Final::Kept(outcome),
        };
        drop(state);
        drop(removed);
        drop(discarded);
        self.coord.shared.changed.notify_all();
        left
    }
}

enum Computed<T> {
    Panicked(JobPanic),
    Stopped,
    Value(T),
}

enum Final<T> {
    Published(Arc<Observed<T>>),
    Kept(Outcome<T>),
}

impl<T> Drop for Runner<T> {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.finish(Computed::Stopped);
        }
    }
}

pub struct Ctx<'a> {
    shared: &'a Arc<Shared>,
    id: u64,
    base: Class,
    stop: &'a (dyn Fn() -> bool + Sync),
    on_class: &'a (dyn Fn(Class) + Sync),
    thread: ThreadId,
    lease: Mutex<Option<Lease>>,
    mode: Mutex<Class>,
    fault: Mutex<Option<JobPanic>>,
}

impl std::fmt::Debug for Ctx<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ctx")
            .field("id", &self.id)
            .field("class", &self.class())
            .finish_non_exhaustive()
    }
}

impl Ctx<'_> {
    fn lease(&self) -> MutexGuard<'_, Option<Lease>> {
        self.lease.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn owner(&self) -> bool {
        thread::current().id() == self.thread
    }

    #[must_use]
    pub fn cancelled(&self) -> bool {
        if self.shared.lock().observe(self.id) {
            return true;
        }
        if (self.stop)() {
            self.shared.lock().terminate(self.id);
            return true;
        }
        false
    }

    #[must_use]
    pub fn class(&self) -> Option<Class> {
        self.lease().as_ref().map(Lease::class)
    }

    pub fn checkpoint(&self) -> bool {
        if self.owner() && !self.retarget() {
            return true;
        }
        self.cancelled()
    }

    pub fn idle<R>(&self, wait: impl FnOnce() -> R) -> Option<R> {
        if !self.owner() {
            return (!self.cancelled()).then(wait);
        }
        *self.lease() = None;
        let out = wait();
        self.admit().then_some(out)
    }

    #[must_use]
    pub fn wanted(&self) -> Class {
        self.want()
    }

    fn want(&self) -> Class {
        self.shared
            .lock()
            .jobs
            .get(&self.id)
            .map_or(self.base, Job::want)
    }

    fn retarget(&self) -> bool {
        let (want, revoked) = self
            .shared
            .lock()
            .jobs
            .get(&self.id)
            .map_or((self.base, false), |j| (j.want(), j.revoked));
        let mut lease = self.lease();
        let Some(held) = lease.as_mut() else {
            drop(lease);
            return self.admit();
        };
        if !revoked && held.class() == want {
            return true;
        }
        #[cfg(any(test, feature = "dev-tools"))]
        {
            let hook = self
                .shared
                .before_move
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(hook) = hook {
                hook();
            }
        }
        if !revoked && held.move_to(want) {
            drop(lease);
            self.apply(want);
            return true;
        }
        *lease = None;
        drop(lease);
        self.admit()
    }

    fn admit(&self) -> bool {
        #[cfg(test)]
        {
            let gate = self
                .shared
                .cuts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .admission
                .clone();
            if let Some(gate) = gate {
                gate.pass();
            }
        }
        #[cfg(test)]
        let mut first = true;
        loop {
            #[cfg(test)]
            {
                if !first {
                    let gate = self
                        .shared
                        .cuts
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .retry
                        .clone();
                    if let Some(gate) = gate {
                        gate.pass();
                    }
                }
                first = false;
            }
            if (self.stop)() {
                let mut state = self.shared.lock();
                #[cfg(any(test, feature = "dev-tools"))]
                state.end_wait(self.id, false);
                state.terminate(self.id);
                return false;
            }
            let mut state = self.shared.lock();
            #[cfg(any(test, feature = "dev-tools"))]
            if state
                .jobs
                .get(&self.id)
                .is_some_and(|j| j.cancel != Cancel::No)
            {
                state.end_wait(self.id, false);
            }
            if state.observe(self.id) {
                return false;
            }
            let want = state.jobs.get(&self.id).map_or(self.base, Job::want);
            if self.shared.caps.of(want) == Some(0) {
                #[cfg(any(test, feature = "dev-tools"))]
                state.end_wait(self.id, false);
                state.terminate(self.id);
                return false;
            }
            #[cfg(any(test, feature = "dev-tools"))]
            state.try_mark(self.id, want);
            if state.take_permit(self.shared.caps, want, self.id) {
                #[cfg(any(test, feature = "dev-tools"))]
                state.end_wait(self.id, true);
                if let Some(job) = state.jobs.get_mut(&self.id) {
                    job.holds = Some(want);
                }
                drop(state);
                *self.lease() = Some(Lease {
                    shared: Arc::clone(self.shared),
                    class: want,
                    job: Some(self.id),
                });
                self.apply(want);
                return true;
            }
            #[cfg(any(test, feature = "dev-tools"))]
            state.begin_wait(self.id, want);
            drop(
                self.shared
                    .changed
                    .wait_timeout(state, PERMIT_SLICE)
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
    }

    fn apply(&self, class: Class) {
        let changed = *self.mode.lock().unwrap_or_else(PoisonError::into_inner) != class;
        if changed {
            if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(|| (self.on_class)(class))) {
                let mut fault = self.fault.lock().unwrap_or_else(PoisonError::into_inner);
                if fault.is_none() {
                    *fault = Some(panic_of(&*payload));
                }
                drop(fault);
                panic::resume_unwind(payload);
            }
            *self.mode.lock().unwrap_or_else(PoisonError::into_inner) = class;
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod observer_tests;
