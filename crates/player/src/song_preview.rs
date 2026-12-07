use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use audio::{BankLimits, Decoded, FileRefusal, PickBudget, Sound};
use bms_model::TimeUs;
use game::sound_sets::{DecodeFile, OneFile, PICK_BYTES};
use game::{AudioControl, PreviewStartError};

use crate::imports::STOP_WAIT;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewKey {
    pub chart: PathBuf,
    pub name: String,
}

impl PreviewKey {
    pub fn of(entry: &library::ChartEntry) -> Option<Self> {
        match &entry.images.as_ref()?.preview {
            library::Name::Named(name) => Some(Self {
                chart: entry.path.clone(),
                name: name.clone(),
            }),
            library::Name::None | library::Name::Overlong => None,
        }
    }
}

struct Ask {
    id: u64,
    key: PreviewKey,
    cancel: Arc<AtomicBool>,
    #[cfg(all(test, feature = "dev-tools"))]
    _alive: Arc<()>,
}

struct Reply {
    id: u64,
    decoded: Result<Arc<Sound>, String>,
}

#[derive(Default)]
struct Slot {
    waiting: Option<Ask>,
    closed: bool,
}

#[derive(Default)]
struct Mailbox {
    slot: Mutex<Slot>,
    put: Condvar,
}

impl Mailbox {
    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn put(&self, ask: Ask) -> bool {
        let replaced = {
            let mut slot = self.lock();
            if slot.closed {
                return false;
            }
            slot.waiting.replace(ask)
        };
        drop(replaced);
        self.put.notify_one();
        true
    }

    fn take(&self) -> Option<Ask> {
        let mut slot = self.lock();
        loop {
            if let Some(ask) = slot.waiting.take() {
                return Some(ask);
            }
            if slot.closed {
                return None;
            }
            slot = self.put.wait(slot).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn close(&self) {
        let dropped = {
            let mut slot = self.lock();
            slot.closed = true;
            slot.waiting.take()
        };
        drop(dropped);
        self.put.notify_all();
    }
}

struct Worker {
    mailbox: Arc<Mailbox>,
    replies: Receiver<Reply>,
    handle: Option<JoinHandle<()>>,
}

pub type Decoder = Arc<dyn DecodeFile + Send + Sync>;

pub const PREVIEW_REST: TimeUs = TimeUs(300_000);

pub struct SongPreview {
    rate: u32,
    decoder: Decoder,
    worker: Option<Worker>,
    asked: u64,
    cursor: Option<PreviewKey>,
    since: TimeUs,
    shown_from: Option<TimeUs>,
    rested: bool,
    flight: Option<(u64, Arc<AtomicBool>)>,
    ready: Option<Arc<Sound>>,
    sent: bool,
    #[cfg(all(test, feature = "dev-tools"))]
    alive: Arc<()>,
}

fn decode(
    key: &PreviewKey,
    rate: u32,
    decoder: &dyn DecodeFile,
    cancel: &AtomicBool,
) -> Result<Arc<Sound>, String> {
    let dir = key.chart.parent().unwrap_or_else(|| Path::new(""));
    let path = match bms_parser::resolve_sound(&key.name, dir) {
        Ok(Some(path)) => path,
        Ok(None) => return Err("it does not exist".to_owned()),
        Err(e) => return Err(e.to_string()),
    };
    let budget = PickBudget::new(PICK_BYTES);
    let cancelled = || cancel.load(Ordering::Acquire);
    match decoder.decode(&path, rate, &budget, &BankLimits::default(), &cancelled) {
        Ok(Decoded::Sound { sound, .. }) if !cancelled() => Ok(Arc::new(sound)),
        Ok(_) | Err(FileRefusal::Cancelled) => Err(FileRefusal::Cancelled.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

fn work(rate: u32, decoder: &Decoder, mailbox: &Mailbox, replies: &SyncSender<Reply>) {
    while let Some(Ask {
        id, key, cancel, ..
    }) = mailbox.take()
    {
        if cancel.load(Ordering::Acquire) {
            continue;
        }
        let decoded = decode(&key, rate, &**decoder, &cancel).map_err(|why| {
            format!(
                "song preview: {} of {} is not played: {why}",
                key.name,
                key.chart.display()
            )
        });
        if replies.send(Reply { id, decoded }).is_err() {
            return;
        }
    }
}

impl SongPreview {
    pub fn new(rate: u32) -> Self {
        Self::with_decoder(rate, Arc::new(OneFile))
    }

    pub fn with_decoder(rate: u32, decoder: Decoder) -> Self {
        Self {
            rate,
            decoder,
            worker: None,
            asked: 0,
            cursor: None,
            since: TimeUs(0),
            shown_from: None,
            rested: false,
            flight: None,
            ready: None,
            sent: false,
            #[cfg(all(test, feature = "dev-tools"))]
            alive: Arc::new(()),
        }
    }

    pub fn cursor(&mut self, control: &mut AudioControl, key: Option<PreviewKey>, now: TimeUs) {
        if key == self.cursor {
            return;
        }
        self.stop(control);
        self.cursor = key;
        self.since = now;
        self.rested = false;
    }

    pub const fn shown(&mut self, at: Option<TimeUs>) {
        self.shown_from = at;
    }

    pub fn due(&self) -> Option<TimeUs> {
        let from = self.since.max(self.shown_from?);
        (self.cursor.is_some() && !self.rested)
            .then(|| TimeUs(from.0.saturating_add(PREVIEW_REST.0)))
    }

    pub fn leave(&mut self, control: &mut AudioControl) {
        self.stop(control);
        self.cursor = None;
    }

    pub fn poll(&mut self, control: &mut AudioControl, now: TimeUs) {
        if self.due().is_some_and(|due| now >= due)
            && let Some(key) = self.cursor.clone()
        {
            self.rested = true;
            self.ask(key);
        }
        while let Some(reply) = self.next_reply() {
            if self.flight.as_ref().is_none_or(|(id, _)| *id != reply.id) {
                continue;
            }
            self.flight = None;
            match reply.decoded {
                Ok(sound) => self.ready = Some(sound),
                Err(line) => log::info!("{line}"),
            }
        }
        let Some(sound) = self.ready.take() else {
            control.previews_unreleased();
            return;
        };
        match control.preview_start(sound) {
            Ok(_) => self.sent = true,
            Err(PreviewStartError::Unreleased(sound) | PreviewStartError::Full(sound)) => {
                self.ready = Some(sound);
            }
            Err(e @ PreviewStartError::Exhausted(_)) => log::warn!("song preview: {e}"),
        }
    }

    pub const fn waiting(&self) -> bool {
        self.flight.is_some() || self.ready.is_some()
    }

    pub fn close(&mut self, control: &mut AudioControl) {
        self.leave(control);
        let Some(mut worker) = self.worker.take() else {
            return;
        };
        worker.mailbox.close();
        let until = Instant::now() + STOP_WAIT;
        while worker.handle.as_ref().is_some_and(|h| !h.is_finished()) {
            while worker.replies.try_recv().is_ok() {}
            if Instant::now() >= until {
                log::warn!("song preview: the worker was left to end with the process");
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        if let Some(handle) = worker.handle.take() {
            let _ = handle.join();
        }
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub const fn asks(&self) -> u64 {
        self.asked
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn requests_alive(&self) -> usize {
        Arc::strong_count(&self.alive) - 1
    }

    fn stop(&mut self, control: &mut AudioControl) {
        if std::mem::take(&mut self.sent) {
            control.preview_stop();
        }
        if let Some((_, cancel)) = self.flight.take() {
            cancel.store(true, Ordering::Release);
        }
        self.ready = None;
    }

    fn ask(&mut self, key: PreviewKey) {
        let Some(mailbox) = self.worker().map(|w| Arc::clone(&w.mailbox)) else {
            return;
        };
        self.asked += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        let ask = Ask {
            id: self.asked,
            key,
            cancel: Arc::clone(&cancel),
            #[cfg(all(test, feature = "dev-tools"))]
            _alive: Arc::clone(&self.alive),
        };
        if mailbox.put(ask) {
            self.flight = Some((self.asked, cancel));
        }
    }

    fn worker(&mut self) -> Option<&Worker> {
        if self.worker.is_none() {
            let mailbox = Arc::new(Mailbox::default());
            let (reply_tx, reply_rx) = mpsc::sync_channel::<Reply>(0);
            let rate = self.rate;
            let decoder = Arc::clone(&self.decoder);
            let theirs = Arc::clone(&mailbox);
            let spawned = thread::Builder::new()
                .name("song-preview".to_owned())
                .spawn(move || work(rate, &decoder, &theirs, &reply_tx));
            match spawned {
                Ok(handle) => {
                    self.worker = Some(Worker {
                        mailbox,
                        replies: reply_rx,
                        handle: Some(handle),
                    });
                }
                Err(e) => log::warn!("song preview: the worker cannot start: {e}"),
            }
        }
        self.worker.as_ref()
    }

    fn next_reply(&mut self) -> Option<Reply> {
        let worker = self.worker.as_mut()?;
        match worker.replies.try_recv() {
            Ok(reply) => Some(reply),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.worker = None;
                self.flight = None;
                None
            }
        }
    }
}

impl Drop for SongPreview {
    fn drop(&mut self) {
        if let Some(worker) = &self.worker {
            worker.mailbox.close();
            if let Some((_, cancel)) = &self.flight {
                cancel.store(true, Ordering::Release);
            }
        }
    }
}

#[cfg(all(test, feature = "dev-tools"))]
mod tests;
