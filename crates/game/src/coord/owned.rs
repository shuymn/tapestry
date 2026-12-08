use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::{
    Cancel, Class, Coordinator, Ctx, Failure, Handle, Job, JobKey, JobPanic, Lease, LoadFailure,
    Observed, Owner, PoisonError, Runner, Slot, Spawner, Subscriber, panic_of,
};

const SETTLE_SLICE: Duration = Duration::from_millis(1);

pub struct OwnedJob<T> {
    coord: Coordinator,
    id: u64,
    slot: Arc<Slot<T>>,
    handle: Option<Handle<T>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl<T> std::fmt::Debug for OwnedJob<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnedJob")
            .field("id", &self.id)
            .field("settled", &self.thread.is_none())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Promotion<T> {
    Live,
    Ending,
    Published(Observed<T>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Handed<T> {
    Changed,
    Published(Observed<T>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Waited<T> {
    Done(Observed<T>),
    Stopped(Option<Observed<T>>),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Settled<T, C> {
    Joined {
        observed: Option<Observed<T>>,
        after_panic: Option<JobPanic>,
        cause: Option<C>,
    },
    Abandoned {
        observed: Option<Arc<Observed<T>>>,
        cause: C,
    },
}

enum Phase {
    Live,
    Ending,
    Published,
}

impl Coordinator {
    pub fn spawn_owned<T, W, C>(
        &self,
        spawner: Spawner,
        key: JobKey,
        (class, promoted, owner): (Class, bool, Owner),
        subscriber: Subscriber,
        on_class: C,
        work: W,
    ) -> Result<OwnedJob<T>, LoadFailure>
    where
        T: Clone + Send + Sync + 'static,
        W: FnOnce(&Ctx<'_>) -> T + Send + 'static,
        C: Fn(Class) + Send + Sync + 'static,
    {
        let kind = key.kind;
        let refused = |e: String| LoadFailure {
            job: kind,
            cause: Failure::ThreadStart(e),
        };
        let slot = Arc::new(Slot::<T>::new());
        let mut state = self.shared.lock();
        if state.keys.contains_key(&key) {
            return Err(LoadFailure {
                job: kind,
                cause: Failure::AlreadyRuns,
            });
        }
        let sub = state.next_id();
        let id = state.next_id();
        let any_slot: Arc<dyn Any + Send + Sync> = Arc::clone(&slot) as _;
        state.jobs.insert(
            id,
            Job {
                key: Some(key.clone()),
                subscribers: vec![(sub, subscriber)],
                cancel: Cancel::No,
                base: class,
                promoted,
                owner,
                responsible: false,
                owned: true,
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
        let runner = Runner {
            coord: self.clone(),
            id,
            base: class,
            mode: Class::Foreground,
            slot: Some(Arc::clone(&slot)),
            done: false,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = spawner
            .spawn_owned(kind, move || {
                let _ = runner.run(&|| stopped.load(Ordering::Acquire), &on_class, work);
            })
            .map_err(|e| refused(e.to_string()))?;
        Ok(OwnedJob {
            coord: self.clone(),
            id,
            slot,
            handle: Some(handle),
            stop,
            thread: Some(thread),
        })
    }
}

impl<T: Clone> OwnedJob<T> {
    fn phase(&self, promote: bool) -> Phase {
        self.coord.shared.update(|state| {
            state.decide(self.id);
            match state.jobs.get_mut(&self.id) {
                None => Phase::Published,
                Some(job) if job.cancel != Cancel::No => Phase::Ending,
                Some(job) => {
                    if promote {
                        job.promoted = true;
                        job.responsible = true;
                    }
                    Phase::Live
                }
            }
        })
    }

    #[must_use]
    pub fn poll(&self) -> Option<Observed<T>> {
        self.slot.record().map(|r| (*r).clone())
    }

    #[must_use]
    pub fn promote_unless_ended(&self) -> Promotion<T> {
        match self.phase(true) {
            Phase::Live => Promotion::Live,
            Phase::Ending => Promotion::Ending,
            Phase::Published => self.poll().map_or(Promotion::Ending, Promotion::Published),
        }
    }

    pub fn demote(&self) {
        self.coord
            .shared
            .update(|state| state.set_promoted(self.id, false));
    }

    #[must_use]
    pub fn to_owner(&self, owner: Owner) -> Handed<T> {
        let changed = self
            .coord
            .shared
            .update(|state| state.jobs.get_mut(&self.id).map(|job| job.owner = owner));
        match changed {
            Some(()) => Handed::Changed,
            None => self.poll().map_or(Handed::Changed, Handed::Published),
        }
    }

    pub fn wait(&self, slice: Duration, mut stop: impl FnMut() -> bool) -> Waited<T> {
        loop {
            if let Some(o) = self.poll() {
                return Waited::Done(o);
            }
            if stop() {
                self.demote();
                return Waited::Stopped(self.poll());
            }
            let state = self.coord.shared.lock();
            if state.jobs.contains_key(&self.id) {
                drop(
                    self.coord
                        .shared
                        .changed
                        .wait_timeout(state, slice)
                        .unwrap_or_else(PoisonError::into_inner),
                );
            }
        }
    }

    pub fn settle<C>(
        mut self,
        bound: Duration,
        clock: &dyn Fn() -> Instant,
        terminal: &mut dyn FnMut() -> Option<C>,
    ) -> Settled<T, C> {
        self.stop.store(true, Ordering::Release);
        drop(self.handle.take());
        let mut cause = None;
        let mut deadline = None;
        loop {
            if self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
                let after_panic = self
                    .thread
                    .take()
                    .and_then(|t| t.join().err())
                    .map(|p| panic_of(&*p));
                if cause.is_none() {
                    cause = terminal();
                }
                return Settled::Joined {
                    observed: self.poll(),
                    after_panic,
                    cause,
                };
            }
            if cause.is_none()
                && let Some(c) = terminal()
            {
                cause = Some(c);
                deadline = Some(clock() + bound);
            }
            if let Some(d) = deadline
                && clock() >= d
                && let Some(cause) = cause.take()
            {
                drop(self.thread.take());
                return Settled::Abandoned {
                    observed: self.slot.record(),
                    cause,
                };
            }
            thread::park_timeout(SETTLE_SLICE);
        }
    }
}

impl<T> OwnedJob<T> {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    #[must_use]
    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl<T> Drop for OwnedJob<T> {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.stop.store(true, Ordering::Release);
            drop(self.handle.take());
            drop(self.thread.take());
            #[cfg(test)]
            self.coord.shared.unsettled.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[derive(Debug)]
pub struct WorkerLeases<'a> {
    coord: &'a Coordinator,
}

#[derive(Debug)]
pub struct WorkerLease {
    _permit: Lease,
}

impl<'a> WorkerLeases<'a> {
    #[must_use]
    pub const fn new(coord: &'a Coordinator) -> Self {
        Self { coord }
    }

    #[must_use]
    pub fn reserve(
        &self,
        ctx: &Ctx<'_>,
        effective_cap: usize,
        extra: usize,
    ) -> Option<WorkerLease> {
        if ctx.wanted() != Class::Foreground || extra >= effective_cap.max(1) - 1 {
            return None;
        }
        self.coord
            .try_lease(Class::Foreground)
            .map(|permit| WorkerLease { _permit: permit })
    }
}

impl WorkerLease {
    pub fn retire(self) {}
}

#[cfg(test)]
mod tests;
