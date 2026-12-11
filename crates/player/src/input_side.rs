#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::Thread;
use std::time::Duration;

use bms_model::TimeUs;
use eval::ControlId;
use game::{Closing, InputWaitError, Opening, ScratchConfig};
use input::hid::HidProduct;
use input::{DeviceId, DeviceKind, Phase, SourceReader, SourceSet, Waker};

use crate::controls::Controls;

pub const INPUT_TIMEOUT: Duration = Duration::from_secs(2);

const WAIT_SLICE: Duration = Duration::from_millis(50);

const HANDOFF_POLL: Duration = Duration::from_micros(200);

/// Stands still during a suspend, unlike the wall clock.
fn awake_time() -> Duration {
    let mut t = 0_u64;
    // SAFETY: one u64 written.
    let _ =
        unsafe { windows::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime(&mut t) };
    // 100 ns units.
    Duration::from_nanos(t.saturating_mul(100))
}

pub enum Request {
    Open {
        lead_in: TimeUs,
        logic: Thread,
        recorded: Recorded,
        gate: Option<u32>,
        focus: Option<u64>,
    },
    Close,
    #[cfg(feature = "dev-tools")]
    LoadingScript {
        at: TimeUs,
    },
    #[cfg(feature = "dev-tools")]
    EndLoadingScript,
    Fence(u64),
    Tap(Box<input::AdjustmentTap>),
    Idle,
    Feed {
        input: input::AutoplayInput,
        queue_capacity: usize,
    },
    Replay(Option<Box<ReplayFeed>>),
    #[cfg(feature = "dev-tools")]
    Switch {
        mode: Box<Mode>,
        sources: input::SourceConfig,
    },
    #[cfg(all(test, feature = "dev-tools"))]
    FenceGate(Box<FenceGate>),
    #[cfg(test)]
    OpenGate(Box<OpenGate>),
}

#[cfg(all(test, feature = "dev-tools"))]
pub struct FenceGate {
    pub before: Box<dyn FnOnce(&mut SourceSet) + Send>,
    pub reached: mpsc::Sender<()>,
    pub resume: mpsc::Receiver<()>,
}

#[derive(Clone, Debug)]
pub struct Recorded {
    pub keyboard: Vec<ControlId>,
    pub controller: Vec<ControlId>,
    pub controller_device: Option<HidProduct>,
    pub scratch: ScratchConfig,
}

pub enum Reply {
    Opened(Opening<SourceReader>, Vec<String>),
    Closed(Closing, Vec<String>),
    Deferred,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandoffKind {
    Feedback,
    Sealed,
}

#[derive(Debug, Default)]
pub struct Handoff {
    pub closing: Closing,
}

impl Handoff {
    fn reserved(arrivals: usize, sources: usize) -> Box<Self> {
        Box::new(Self {
            closing: Closing {
                arrivals: Vec::with_capacity(arrivals),
                overflowed: false,
                source_limited: false,
                axis_out_of_range: Vec::with_capacity(sources),
            },
        })
    }

    fn fill(&mut self, sources: &SourceSet) {
        let c = &mut self.closing;
        c.arrivals.clear();
        let room = c.arrivals.capacity();
        c.arrivals
            .extend(sources.arrivals().iter().take(room).copied());
        c.overflowed = sources.overflowed();
        c.source_limited = sources.source_limited();
        c.axis_out_of_range.clear();
        let room = c.axis_out_of_range.capacity();
        c.axis_out_of_range
            .extend(sources.axis_out_of_range().take(room));
    }
}

#[derive(Debug, Default)]
pub struct InputState {
    tripped: AtomicBool,
    connected: AtomicBool,
    gone: AtomicBool,
    failed: std::sync::OnceLock<InputWaitError>,
    #[cfg(feature = "dev-tools")]
    wakes: std::sync::atomic::AtomicU64,
}

impl InputState {
    fn failure(&self) -> Option<InputWaitError> {
        self.failed.get().copied().or_else(|| {
            self.gone
                .load(Ordering::Acquire)
                .then_some(InputWaitError::Gone)
        })
    }
}

#[derive(Clone, Debug)]
pub struct InputFailure(Arc<InputState>);

impl InputFailure {
    pub fn get(&self) -> Option<InputWaitError> {
        self.0.failure()
    }
}

fn published_opening(controls: &Controls, generation: u32) {
    controls.tuning().activity().set_opened(generation);
}

fn focus_moved(controls: &Controls, accepted: Option<u64>) -> bool {
    accepted.is_some_and(|g| controls.tuning().focus_losses() != g)
}

#[cfg(test)]
pub struct OpenGate {
    pub reached: mpsc::Sender<()>,
    pub resume: mpsc::Receiver<()>,
}

pub struct InputLink {
    requests: Sender<Request>,
    replies: Receiver<Reply>,
    state: Arc<InputState>,
    waker: Waker,
    timeout: Duration,
    awake: fn() -> Duration,
    handoffs: rtrb::Producer<HandoffKind>,
    handed: rtrb::Consumer<Box<Handoff>>,
    spent: Option<Box<Handoff>>,
}

impl InputLink {
    pub fn open(&mut self, request: Request) -> Result<Opening<SourceReader>, InputWaitError> {
        match self.open_candidate(request)? {
            Some(o) => Ok(o),
            None => unreachable!("an ungated open is never deferred"),
        }
    }

    pub fn open_candidate(
        &mut self,
        request: Request,
    ) -> Result<Option<Opening<SourceReader>>, InputWaitError> {
        match self.ask(request)? {
            Reply::Opened(o, lines) => {
                print_lines(&lines);
                Ok(Some(o))
            }
            Reply::Deferred => Ok(None),
            Reply::Closed(..) => unreachable!("an open is answered by an opening"),
        }
    }

    pub fn tap(&self, tap: input::AdjustmentTap) {
        if self.state.failed.get().is_none()
            && self.requests.send(Request::Tap(Box::new(tap))).is_ok()
        {
            self.waker.wake();
        }
    }

    pub fn request_fence(&self, n: u64) {
        if self.state.failed.get().is_none() && self.requests.send(Request::Fence(n)).is_ok() {
            self.waker.wake();
        }
    }

    #[cfg(feature = "dev-tools")]
    pub fn loading_script(&self, at: TimeUs) {
        if self.state.failed.get().is_none()
            && self.requests.send(Request::LoadingScript { at }).is_ok()
        {
            self.waker.wake();
        }
    }

    #[cfg(feature = "dev-tools")]
    pub fn end_loading_script(&self) {
        if self.state.failed.get().is_none()
            && self.requests.send(Request::EndLoadingScript).is_ok()
        {
            self.waker.wake();
        }
    }

    #[must_use]
    pub fn awake_now(&self) -> Duration {
        (self.awake)()
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub(crate) fn set_awake(&mut self, awake: fn() -> Duration) {
        self.awake = awake;
    }

    pub fn wake_input(&self) {
        self.waker.wake();
    }

    #[must_use]
    pub fn gone(&self) -> bool {
        self.state.gone.load(Ordering::Acquire)
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn fence_gate(&self, gate: FenceGate) {
        if self.state.failed.get().is_none()
            && self
                .requests
                .send(Request::FenceGate(Box::new(gate)))
                .is_ok()
        {
            self.waker.wake();
        }
    }

    #[cfg(test)]
    pub fn open_gate(&self, gate: OpenGate) {
        if self.state.failed.get().is_none()
            && self
                .requests
                .send(Request::OpenGate(Box::new(gate)))
                .is_ok()
        {
            self.waker.wake();
        }
    }

    #[cfg(feature = "dev-tools")]
    pub fn fail_for_script(&self) {
        self.state.gone.store(true, Ordering::Release);
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub fn failer(&self) -> impl Fn() + Send + Sync + use<> {
        let state = Arc::clone(&self.state);
        move || state.gone.store(true, Ordering::Release)
    }

    pub fn hand_off(&mut self) -> Result<Closing, InputWaitError> {
        self.exchange(HandoffKind::Feedback)
    }

    pub fn abort_close(&mut self) -> Result<Closing, InputWaitError> {
        self.exchange(HandoffKind::Sealed)
    }

    fn exchange(&mut self, kind: HandoffKind) -> Result<Closing, InputWaitError> {
        if let Some(e) = self.state.failed.get().copied() {
            return Err(e);
        }
        let sent = self.handoffs.push(kind).map_err(|_| InputWaitError::Gone);
        let answer = sent.and_then(|()| {
            self.waker.wake();
            let since = (self.awake)();
            loop {
                if let Ok(h) = self.handed.pop() {
                    return Ok(h);
                }
                if self.state.gone.load(Ordering::Acquire) || self.handed.is_abandoned() {
                    return Err(InputWaitError::Gone);
                }
                if (self.awake)().saturating_sub(since) >= self.timeout {
                    return Err(InputWaitError::Timeout);
                }
                std::thread::sleep(HANDOFF_POLL);
            }
        });
        match answer {
            Ok(mut h) => {
                let closing = std::mem::take(&mut h.closing);
                self.spent = Some(h);
                Ok(closing)
            }
            Err(e) => {
                let _ = self.state.failed.set(e);
                Err(e)
            }
        }
    }

    pub fn close(&mut self) -> Result<Closing, InputWaitError> {
        self.spent = None;
        match self.ask(Request::Close)? {
            Reply::Closed(c, lines) => {
                print_lines(&lines);
                Ok(c)
            }
            Reply::Opened(..) | Reply::Deferred => unreachable!("a close is answered by a closing"),
        }
    }

    pub fn feed(&self, input: input::AutoplayInput, queue_capacity: usize) {
        let feed = Request::Feed {
            input,
            queue_capacity,
        };
        if self.state.failed.get().is_none() && self.requests.send(feed).is_ok() {
            self.waker.wake();
        }
    }

    #[cfg(feature = "dev-tools")]
    pub fn switch(&self, mode: Mode, sources: input::SourceConfig) {
        let switch = Request::Switch {
            mode: Box::new(mode),
            sources,
        };
        if self.state.failed.get().is_none() && self.requests.send(switch).is_ok() {
            self.waker.wake();
        }
    }

    pub fn replay(&self, feed: Option<ReplayFeed>) {
        let request = Request::Replay(feed.map(Box::new));
        if self.state.failed.get().is_none() && self.requests.send(request).is_ok() {
            self.waker.wake();
        }
    }

    pub fn idle(&self) {
        if self.state.failed.get().is_none() && self.requests.send(Request::Idle).is_ok() {
            self.waker.wake();
        }
    }

    fn ask(&mut self, request: Request) -> Result<Reply, InputWaitError> {
        if let Some(e) = self.state.failed.get().copied() {
            return Err(e);
        }
        let reply = self.wait(request);
        if let Err(e) = reply {
            let _ = self.state.failed.set(e);
        }
        reply
    }

    fn wait(&self, request: Request) -> Result<Reply, InputWaitError> {
        self.requests
            .send(request)
            .map_err(|_| InputWaitError::Gone)?;
        self.waker.wake();
        let since = (self.awake)();
        loop {
            match self.replies.recv_timeout(WAIT_SLICE) {
                Ok(reply) => return Ok(reply),
                Err(RecvTimeoutError::Disconnected) => return Err(InputWaitError::Gone),
                Err(RecvTimeoutError::Timeout) => {
                    if (self.awake)().saturating_sub(since) >= self.timeout {
                        return Err(InputWaitError::Timeout);
                    }
                }
            }
        }
    }

    pub fn failure(&self) -> Option<InputWaitError> {
        self.state.failure()
    }

    pub fn failure_handle(&self) -> InputFailure {
        InputFailure(Arc::clone(&self.state))
    }

    #[cfg(feature = "dev-tools")]
    pub fn wakes(&self) -> u64 {
        self.state.wakes.load(Ordering::Relaxed)
    }

    pub fn tripped(&self) -> bool {
        self.state.tripped.load(Ordering::Acquire)
    }

    pub fn connected(&self) -> bool {
        self.state.connected.load(Ordering::Acquire)
    }
}

fn print_lines(lines: &[String]) {
    for line in lines {
        eprintln!("{line}");
    }
}

#[derive(Debug)]
pub struct ReplayFeed {
    start: eval::InputStart,
    events: Vec<eval::PhysicalInputEvent>,
    kinds: Vec<DeviceKind>,
    axes: Vec<Vec<input::hid::AxisCap>>,
    queue: usize,
}

impl ReplayFeed {
    pub fn of(record: &replay::PlayRecord) -> Self {
        Self {
            start: record.start.clone(),
            events: record.events.clone(),
            kinds: record
                .devices
                .sources
                .iter()
                .map(|s| match s.kind {
                    replay::DeviceKind::Keyboard => DeviceKind::Keyboard,
                    replay::DeviceKind::Controller => DeviceKind::Controller,
                })
                .collect(),
            axes: record
                .devices
                .sources
                .iter()
                .map(|s| input::declared_axes(&s.profile))
                .collect(),
            queue: game::replay_queue_capacity(record),
        }
    }

    fn device(i: usize) -> DeviceId {
        DeviceId(input::REPLAY_DEVICES.wrapping_add(i as u64))
    }

    fn script(&self, held_at: TimeUs, origin: TimeUs) -> input::ScriptedInput {
        let mut script = input::ScriptedInput::from_log_on(
            &self.start,
            &self.events,
            &self.kinds,
            (input::REPLAY_DEVICES, held_at, origin),
        )
        .fed();
        for (i, axes) in self.axes.iter().enumerate() {
            script = script.with_axes(Self::device(i), axes);
        }
        script
    }
}

pub enum Mode {
    Clock,
    Autoplay(input::AutoplayInput),
    #[cfg(feature = "dev-tools")]
    Script(Box<Script>),
}

#[cfg(feature = "dev-tools")]
pub struct Script {
    pub log: input::ScriptedInput,
    pub current: input::ScriptedInput,
    pub sources: input::SourceConfig,
    pub loading: Option<input::ScriptedInput>,
}

pub struct Hook {
    requests: Receiver<Request>,
    replies: Sender<Reply>,
    state: Arc<InputState>,
    controls: Arc<Controls>,
    mode: Mode,
    logic: Option<Thread>,
    origin: Option<TimeUs>,
    participants: Vec<(DeviceId, Option<u64>)>,
    phase: Phase,
    ingress_seen: input::Ingress,
    script_origin: Option<TimeUs>,
    handoffs: rtrb::Consumer<HandoffKind>,
    handed: rtrb::Producer<Box<Handoff>>,
    handoff: Option<Box<Handoff>>,
    #[cfg(feature = "dev-tools")]
    loading: Option<(input::ScriptedInput, TimeUs)>,
    #[cfg(all(test, feature = "dev-tools"))]
    fence_gate: Option<Box<FenceGate>>,
    #[cfg(test)]
    open_gate: Option<Box<OpenGate>>,
    #[cfg(feature = "dev-tools")]
    pad: Option<PadFeed>,
    replay: Option<(Box<ReplayFeed>, usize)>,
    replaying: Option<input::ScriptedInput>,
    played_back: bool,
}

#[cfg(feature = "dev-tools")]
struct PadFeed {
    shared: Arc<crate::dev::scenario::Pad>,
    items: Vec<crate::dev::scenario::PadItem>,
    connected: bool,
}

#[cfg(feature = "dev-tools")]
impl PadFeed {
    fn connect(&mut self, sources: &mut SourceSet) {
        let device = crate::dev::scenario::PAD_DEVICE;
        sources.connect(device, DeviceKind::Controller);
        if let Some(product) = self.shared.product() {
            sources.set_product(device, product);
        }
        self.connected = true;
    }

    fn next(&self, now: TimeUs) -> Option<TimeUs> {
        use crate::dev::scenario::PadAt;
        let clock = self
            .items
            .iter()
            .filter_map(|i| match i.at {
                PadAt::Clock(t) => Some(t),
                PadAt::Chart(_) | PadAt::Loading(_) => None,
            })
            .min();
        let waiting = self.items.iter().any(|i| !matches!(i.at, PadAt::Clock(_)));
        let poll = waiting.then(|| TimeUs(now.0.saturating_add(10_000)));
        match (clock, poll) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

pub fn link(controls: Arc<Controls>, mode: Mode, waker: Waker) -> (Hook, InputLink) {
    let (req_tx, req_rx) = mpsc::channel();
    let (rep_tx, rep_rx) = mpsc::channel();
    let state = Arc::new(InputState::default());
    let (handoff_tx, handoff_rx) = rtrb::RingBuffer::new(1);
    let (handed_tx, handed_rx) = rtrb::RingBuffer::new(1);
    (
        Hook {
            requests: req_rx,
            replies: rep_tx,
            state: Arc::clone(&state),
            controls,
            mode,
            logic: None,
            origin: None,
            participants: Vec::new(),
            phase: Phase::Tail,
            ingress_seen: input::Ingress::INITIAL,
            script_origin: None,
            handoffs: handoff_rx,
            handed: handed_tx,
            handoff: None,
            #[cfg(feature = "dev-tools")]
            loading: None,
            #[cfg(all(test, feature = "dev-tools"))]
            fence_gate: None,
            #[cfg(test)]
            open_gate: None,
            #[cfg(feature = "dev-tools")]
            pad: None,
            replay: None,
            replaying: None,
            played_back: false,
        },
        InputLink {
            requests: req_tx,
            replies: rep_rx,
            state,
            waker,
            timeout: INPUT_TIMEOUT,
            awake: awake_time,
            handoffs: handoff_tx,
            handed: handed_rx,
            spent: None,
        },
    )
}

impl Drop for Hook {
    fn drop(&mut self) {
        self.state.gone.store(true, Ordering::Release);
    }
}

impl Hook {
    pub fn wake(&mut self, sources: &mut SourceSet, now: TimeUs) -> Phase {
        #[cfg(feature = "dev-tools")]
        self.state.wakes.fetch_add(1, Ordering::Relaxed);
        match (&mut self.mode, self.origin) {
            (Mode::Autoplay(feeder), Some(origin)) => {
                input::InputAdapter::poll(feeder, TimeUs(now.0 - origin.0), sources);
            }
            (Mode::Autoplay(_), None) => sources.end_batch(now),
            (Mode::Clock, Some(origin)) => {
                if let Some(script) = &mut self.replaying {
                    sources.set_publish_limit(
                        script
                            .next_after(now)
                            .map(|at| TimeUs(at.0.saturating_sub(origin.0))),
                    );
                    input::InputAdapter::poll(script, now, sources);
                }
            }
            #[cfg(feature = "dev-tools")]
            (Mode::Script(script), origin) => {
                if let Some((loading, at)) = &mut self.loading {
                    sources.set_presentation_offset(*at);
                    input::InputAdapter::poll(loading, TimeUs(now.0 - at.0), sources);
                } else if let Some(origin) = self.script_origin.or(origin) {
                    input::InputAdapter::poll(
                        &mut script.current,
                        TimeUs(now.0 - origin.0),
                        sources,
                    );
                }
            }
            _ => {}
        }
        while let Ok(request) = self.requests.try_recv() {
            let reply = match request {
                Request::Open {
                    lead_in,
                    logic,
                    recorded,
                    gate,
                    focus,
                } => match self.open(sources, now, lead_in, logic, &recorded, (gate, focus)) {
                    Some((opening, lines)) => {
                        self.phase = Phase::Open;
                        Reply::Opened(opening, lines)
                    }
                    None => Reply::Deferred,
                },
                Request::Tap(mut tap) => {
                    sources.set_presentation_focus(self.controls.presentation_focus().clone());
                    tap.set_activity(Arc::clone(self.controls.tuning().activity()));
                    sources.set_adjustment(*tap);
                    if let Some(tap) = sources.adjustment_mut() {
                        tap.set_pad_scene(self.controls.pad_scene().clone());
                    }
                    continue;
                }
                #[cfg(feature = "dev-tools")]
                Request::LoadingScript { at } => {
                    if let Mode::Script(script) = &self.mode
                        && let Some(loading) = &script.loading
                        && self.origin.is_none()
                    {
                        self.loading = Some((loading.clone(), at));
                    }
                    continue;
                }
                #[cfg(feature = "dev-tools")]
                Request::EndLoadingScript => {
                    self.loading = None;
                    sources.set_wake_at(None);
                    continue;
                }
                Request::Fence(n) => {
                    #[cfg(all(test, feature = "dev-tools"))]
                    let gate = self.fence_gate.take().map(|gate| {
                        let FenceGate {
                            before,
                            reached,
                            resume,
                        } = *gate;
                        before(sources);
                        (reached, resume)
                    });
                    if self.publish_panels(sources) {
                        self.controls.wake_game();
                    }
                    if let Some(tap) = sources.adjustment_mut() {
                        tap.fence(n, now);
                    }
                    #[cfg(all(test, feature = "dev-tools"))]
                    if let Some((reached, resume)) = gate {
                        let _ = reached.send(());
                        let _ = resume.recv_timeout(Duration::from_secs(60));
                    }
                    continue;
                }
                #[cfg(all(test, feature = "dev-tools"))]
                Request::FenceGate(gate) => {
                    self.fence_gate = Some(gate);
                    continue;
                }
                #[cfg(test)]
                Request::OpenGate(gate) => {
                    self.open_gate = Some(gate);
                    continue;
                }
                Request::Close => {
                    let (closing, lines) = self.close(sources);
                    self.phase = Phase::Tail;
                    Reply::Closed(closing, lines)
                }
                Request::Idle => {
                    if self.phase != Phase::Open {
                        self.phase = Phase::Idle;
                    }
                    continue;
                }
                Request::Feed {
                    input,
                    queue_capacity,
                } => {
                    if let Mode::Autoplay(feeder) = &mut self.mode {
                        *feeder = input;
                        sources.set_queue_capacity(queue_capacity);
                    }
                    continue;
                }
                Request::Replay(feed) => {
                    self.end_playback(sources);
                    if let Some((_, capacity)) = self.replay.take() {
                        sources.set_queue_capacity(capacity);
                    }
                    sources.reserve_fed(feed.as_ref().map_or(0, |f| f.kinds.len()));
                    if let Some(feed) = feed {
                        let capacity = sources.queue_capacity();
                        sources.set_queue_capacity(capacity.max(feed.queue));
                        self.replay = Some((feed, capacity));
                    }
                    continue;
                }
                #[cfg(feature = "dev-tools")]
                Request::Switch {
                    mode,
                    sources: config,
                } => {
                    if self.origin.is_none() && sources.reset(config).is_ok() {
                        self.mode = *mode;
                        if let Some(p) = &mut self.pad
                            && p.connected
                        {
                            p.connect(sources);
                        }
                    }
                    continue;
                }
            };
            self.publish(sources);
            let _ = self.replies.send(reply);
        }
        #[cfg(feature = "dev-tools")]
        self.feed_pad(sources, now);
        if let Ok(kind) = self.handoffs.pop() {
            let mut handoff = self.handoff.take().unwrap_or_default();
            handoff.fill(sources);
            match kind {
                HandoffKind::Feedback => sources.hand_off(),
                HandoffKind::Sealed => sources.seal_recording(),
            }
            let _ = self.handed.push(handoff);
        }
        #[cfg(feature = "dev-tools")]
        {
            let loading = self
                .loading
                .as_ref()
                .and_then(|(l, at)| l.next_at().map(|t| TimeUs(t.0.saturating_add(at.0))));
            match self.pad.as_ref().map(|p| p.next(now)) {
                Some(pad) => sources.set_wake_at(match (loading, pad) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                }),
                None if self.loading.is_some() => sources.set_wake_at(loading),
                None => {}
            }
        }
        self.publish(sources);
        if self.origin.is_some()
            && let Some(logic) = &self.logic
        {
            logic.unpark();
        }
        if let Some(post) = sources.take_pad(now) {
            self.controls.pad_command(post);
        }
        self.menu(sources, now);
        self.phase
    }

    #[cfg(feature = "dev-tools")]
    pub fn set_pad(&mut self, pad: Arc<crate::dev::scenario::Pad>) {
        self.pad = Some(PadFeed {
            shared: pad,
            items: Vec::with_capacity(256),
            connected: false,
        });
    }

    #[cfg(feature = "dev-tools")]
    fn feed_pad(&mut self, sources: &mut SourceSet, now: TimeUs) {
        use crate::dev::scenario::{PAD_DEVICE, PadAt};
        let origin = self.origin;
        let scene = self.controls.pad_scene().read_since();
        let Some(pad) = &mut self.pad else {
            return;
        };
        pad.shared.take_into(&mut pad.items);
        let entry = pad.shared.selection();
        pad.items
            .retain(|i| !matches!(i.at, PadAt::Chart(_) | PadAt::Loading(_)) || i.entry == entry);
        if pad.items.is_empty() {
            return;
        }
        if !pad.connected {
            pad.connect(sources);
        }
        let loading = (scene.0 == input::PadMeaning::Leave).then(|| scene.1.unwrap_or(now));
        for item in &mut pad.items {
            item.at = match item.at {
                PadAt::Chart(t) if let Some(o) = origin => {
                    PadAt::Clock(TimeUs(o.0.saturating_add(t.0)))
                }
                PadAt::Loading(t) if let Some(l) = loading => {
                    PadAt::Clock(TimeUs(l.0.saturating_add(t.0)))
                }
                at => at,
            };
        }
        let batch = TimeUs(now.0.saturating_sub(sources.presentation_offset().0));
        while let Some(t) = pad
            .items
            .iter()
            .filter_map(|i| match i.at {
                PadAt::Clock(t) if t <= now => Some(t),
                _ => None,
            })
            .min()
        {
            sources.begin_batch(batch);
            let mut n = 0;
            for item in pad.items.iter().filter(|i| i.at == PadAt::Clock(t)) {
                sources.packet(&input::Packet {
                    device: PAD_DEVICE,
                    control: item.control,
                    value: item.value,
                    background: false,
                });
                n += u64::from(item.now);
            }
            sources.end_batch(batch);
            pad.items.retain(|i| i.at != PadAt::Clock(t));
            pad.shared.feed(n);
        }
    }

    fn menu(&mut self, sources: &mut SourceSet, now: TimeUs) {
        let mut wake = self.publish_panels(sources);
        let active = self.phase == Phase::Idle && self.controls.focused();
        if let Some(menu) = sources.menu_mut() {
            menu.set_active(active);
        }
        sources.tick_menu(now);
        if let Some(menu) = sources.menu_mut() {
            wake |= menu.take_sent();
        }
        if wake {
            self.controls.wake_game();
        }
    }

    fn publish_panels(&mut self, sources: &mut SourceSet) -> bool {
        let word = self.controls.ingress();
        if word != self.ingress_seen {
            self.ingress_seen = word;
            if let Some(tap) = sources.adjustment_mut() {
                tap.mask_held_panels();
            }
        }
        let active = self.phase == Phase::Idle && self.controls.focused() && word.is_open();
        let (_, losses) = self.controls.presentation_focus().read();
        sources
            .adjustment_mut()
            .is_some_and(|tap| tap.publish_panels(active, losses))
    }

    fn publish(&self, sources: &SourceSet) {
        self.state
            .tripped
            .store(sources.gate().is_tripped(), Ordering::Release);
        let connected = if self.played_back {
            sources.devices().next().is_some()
        } else {
            self.participants
                .iter()
                .any(|&(d, c)| c.is_some() && sources.connection(d) == c)
        };
        self.state.connected.store(connected, Ordering::Release);
    }

    fn open(
        &mut self,
        sources: &mut SourceSet,
        now: TimeUs,
        lead_in: TimeUs,
        logic: Thread,
        recorded: &Recorded,
        (gate, focus): (Option<u32>, Option<u64>),
    ) -> Option<(Opening<SourceReader>, Vec<String>)> {
        let origin = TimeUs(now.0 + lead_in.0);
        let mut lines = Vec::new();
        let start = match &mut self.mode {
            Mode::Clock => {
                if self.replay.is_some() {
                    self.play_back(sources, now, origin);
                } else {
                    self.end_playback(sources);
                    if !take_part(sources, recorded) {
                        lines.push(
                            "input: the controller set up in `tapestry keys` is not connected; this play uses the keyboard bindings only".to_owned()
                        );
                    }
                }
                reset_gate(sources, &self.controls);
                let start = match gate {
                    None => sources.open_play(now, origin),
                    Some(generation) => {
                        if focus_moved(&self.controls, focus) {
                            self.end_playback(sources);
                            return None;
                        }
                        let Some(start) =
                            candidate(sources.open_candidate(now, origin, generation))
                        else {
                            self.end_playback(sources);
                            return None;
                        };
                        published_opening(&self.controls, generation);
                        start
                    }
                };
                let n = sources.left_out();
                if n > 0 {
                    lines.push(format!(
                        "input: {n} connected device(s) take no part in this play: more devices than sources; a keyboard left out records nothing, and the log is marked incomplete"
                    ));
                }
                start
            }
            Mode::Autoplay(feeder) => {
                feeder.restart(sources, recorded.keyboard.clone());
                let others: Vec<DeviceId> = sources
                    .devices()
                    .map(|(d, _)| d)
                    .filter(|&d| d != input::AUTOPLAY_DEVICE)
                    .collect();
                for d in others {
                    sources.set_takes_part(d, false);
                }
                #[cfg(feature = "dev-tools")]
                if self.pad.as_ref().is_some_and(|p| p.connected) {
                    let pad = crate::dev::scenario::PAD_DEVICE;
                    sources.set_takes_part(pad, true);
                    sources.set_recorded(pad, recorded.controller.clone());
                }
                reset_gate(sources, &self.controls);
                sources.set_presentation_offset(origin);
                match gate {
                    None => sources.open_recording(TimeUs(-lead_in.0)),
                    Some(generation) => {
                        if focus_moved(&self.controls, focus) {
                            return None;
                        }
                        let start = candidate(sources.open_candidate(
                            TimeUs(-lead_in.0),
                            TimeUs(0),
                            generation,
                        ))?;
                        published_opening(&self.controls, generation);
                        start
                    }
                }
            }
            #[cfg(feature = "dev-tools")]
            Mode::Script(script) => {
                let loading = self.loading.is_some();
                let script_origin = match self.script_origin.filter(|_| gate.is_some()) {
                    Some(o) => o,
                    None if loading => {
                        script.current = script.log.clone();
                        origin
                    }
                    None => {
                        script.current = script.log.clone();
                        #[expect(
                            clippy::expect_used,
                            reason = "the run's source set was made with these sizes"
                        )]
                        sources
                            .reset(script.sources.clone())
                            .expect("the run's source set was made with these sizes");
                        if let Some(p) = &mut self.pad
                            && p.connected
                        {
                            p.connect(sources);
                            sources.set_recorded(
                                crate::dev::scenario::PAD_DEVICE,
                                recorded.controller.clone(),
                            );
                        }
                        origin
                    }
                };
                let open_at = TimeUs(now.0 - script_origin.0);
                input::InputAdapter::poll(&mut script.current, TimeUs(open_at.0 - 1), sources);
                reset_gate(sources, &self.controls);
                self.script_origin = Some(script_origin);
                sources.set_presentation_offset(script_origin);
                match gate {
                    None => sources.open_recording(open_at),
                    Some(generation) => {
                        let chart0 = TimeUs(open_at.0 + lead_in.0);
                        if focus_moved(&self.controls, focus) {
                            return None;
                        }
                        let start = candidate(sources.open_candidate(open_at, chart0, generation))?;
                        published_opening(&self.controls, generation);
                        self.loading = None;
                        sources.set_wake_at(None);
                        start
                    }
                }
            }
        };
        #[cfg(test)]
        if gate.is_some()
            && let Some(g) = self.open_gate.take()
        {
            let _ = g.reached.send(());
            let _ = g.resume.recv_timeout(Duration::from_secs(60));
        }
        self.origin = Some(origin);
        self.logic = Some(logic);
        self.handoff = Some(Handoff::reserved(
            sources.max_arrivals(),
            sources.participants().count(),
        ));
        self.participants = sources
            .participants()
            .map(|(d, _)| (d, sources.connection(d)))
            .collect();
        self.played_back = false;
        let opening = Opening {
            origin,
            start,
            readers: sources.take_readers(),
            kinds: sources.participants().map(|(_, k)| k).collect(),
            axes: sources
                .participants()
                .map(|(d, _)| sources.axes(d).to_vec())
                .collect(),
        };
        Some((opening, lines))
    }

    fn play_back(&mut self, sources: &mut SourceSet, now: TimeUs, origin: TimeUs) {
        let Some((feed, _)) = &self.replay else {
            return;
        };
        for i in 0..feed.kinds.len() {
            sources.disconnect(ReplayFeed::device(i));
        }
        sources.set_watched(true);
        let held_at = TimeUs(now.0.saturating_sub(1));
        let mut script = feed.script(held_at, origin);
        input::InputAdapter::poll(&mut script, held_at, sources);
        sources.set_publish_limit(
            script
                .next_at()
                .map(|at| TimeUs(at.0.saturating_sub(origin.0))),
        );
        self.replaying = Some(script);
    }

    fn end_playback(&mut self, sources: &mut SourceSet) -> bool {
        if self.replaying.take().is_none() {
            return false;
        }
        if let Some((feed, _)) = &self.replay {
            for i in 0..feed.kinds.len() {
                sources.disconnect(ReplayFeed::device(i));
            }
        }
        sources.set_watched(false);
        sources.set_publish_limit(None);
        true
    }

    fn close(&mut self, sources: &mut SourceSet) -> (Closing, Vec<String>) {
        let closed = Closing {
            arrivals: sources.arrivals().to_vec(),
            overflowed: sources.overflowed(),
            source_limited: sources.source_limited(),
            axis_out_of_range: sources.axis_out_of_range().collect(),
        };
        let lines = out_of_range_warnings(sources);
        sources.close_recording();
        self.origin = None;
        self.played_back = self.end_playback(sources);
        sources.set_presentation_offset(TimeUs(0));
        self.script_origin = None;
        self.handoff = None;
        (closed, lines)
    }
}

fn candidate(start: Option<&eval::InputStart>) -> Option<eval::InputStart> {
    let start = start?;
    let mut copy = eval::InputStart {
        opened_at: start.opened_at,
        held: Vec::with_capacity(start.held.capacity()),
    };
    copy.held.extend_from_slice(&start.held);
    Some(copy)
}

fn out_of_range_warnings(sources: &SourceSet) -> Vec<String> {
    let mut lines = Vec::new();
    let counts = sources
        .axis_out_of_range()
        .zip(sources.axis_out_of_set_range());
    for (i, (n, set)) in counts.enumerate() {
        if set > 0 {
            lines.push(format!(
                "input: source {i} reported {set} axis values outside the scratch range device.toml sets; correct it there or capture the scratch again in `tapestry keys`"
            ));
        }
        let declared = n - set;
        if declared > 0 {
            lines.push(format!(
                "input: source {i} reported {declared} axis values outside the range its controller declares; set its scratch range in device.toml"
            ));
        }
    }
    lines
}

fn take_part(sources: &mut SourceSet, recorded: &Recorded) -> bool {
    let devices: Vec<_> = sources.devices().collect();
    let mut matched = false;
    for (d, kind) in devices {
        let (list, takes_part) = match kind {
            DeviceKind::Keyboard => (&recorded.keyboard, true),
            DeviceKind::Controller => {
                let mine = !matched
                    && recorded
                        .controller_device
                        .is_some_and(|p| sources.has_product(d, p));
                matched |= mine;
                let ranges = if mine {
                    sources
                        .axes(d)
                        .iter()
                        .filter(|c| recorded.controller.contains(&c.control))
                        .map(|c| (c.control, recorded.scratch.range(c), c))
                        .filter(|&(_, range, c)| range != (!c.relative).then_some((c.min, c.max)))
                        .map(|(control, range, _)| (control, range))
                        .collect()
                } else {
                    Vec::new()
                };
                sources.set_axis_ranges(d, ranges);
                (&recorded.controller, mine)
            }
        };
        sources.set_recorded(d, list.clone());
        sources.set_takes_part(d, takes_part);
    }
    matched || recorded.controller_device.is_none()
}

fn reset_gate(sources: &mut SourceSet, controls: &Controls) {
    sources.gate_mut().reset();
    if !controls.focused() {
        sources.gate().latch();
    }
}

#[cfg(test)]
mod tests {
    use bms_model::TimeUs;
    use eval::ControlId;
    use game::ScratchConfig;
    use input::hid::{
        AxisCap, HidDevice, HidLayout, HidProduct, HidReport, axis_cap, axis_control,
    };
    use input::{Capture, DeviceId, DeviceKind, Packet, SourceConfig, SourceSet};

    use super::{Recorded, out_of_range_warnings, take_part};

    const CONFIGURED: HidProduct = HidProduct {
        vendor_id: 0x1A2B,
        product_id: 0x3C4D,
        interface: Some(1),
    };
    const OTHER_FUNCTION: HidProduct = HidProduct {
        interface: Some(0),
        ..CONFIGURED
    };
    const GAMEPAD: HidProduct = HidProduct {
        vendor_id: 0x5E6F,
        product_id: 0x7081,
        interface: None,
    };
    const BUTTON: ControlId = ControlId(1);

    fn recorded(device: Option<HidProduct>) -> Recorded {
        Recorded {
            keyboard: vec![ControlId(0x0e), ControlId(0x01)],
            controller: vec![BUTTON],
            controller_device: device,
            scratch: ScratchConfig::default(),
        }
    }

    fn set_of(max_sources: usize) -> SourceSet {
        SourceSet::new(SourceConfig {
            max_devices: 8,
            max_sources,
            max_held: 8,
            queue_capacity: 64,
            max_arrivals: 2,
        })
        .unwrap()
    }

    fn devices(controllers: &[(u64, HidProduct)]) -> SourceSet {
        let mut set = set_of(8);
        set.begin_batch(TimeUs(0));
        for d in [1, 2] {
            set.connect(DeviceId(d), DeviceKind::Keyboard);
        }
        for &(d, product) in controllers {
            set.connect(DeviceId(d), DeviceKind::Controller);
            set.set_product(DeviceId(d), product);
        }
        set.end_batch(TimeUs(0));
        set
    }

    fn press(device: u64) -> Packet {
        Packet {
            device: DeviceId(device),
            control: BUTTON,
            value: 1,
            background: false,
        }
    }

    fn play(set: &mut SourceSet, pressed: &[u64]) -> (Vec<u64>, Vec<u64>) {
        set.open_recording(TimeUs(10));
        let mut readers = set.take_readers();
        let sources: Vec<u64> = set.participants().map(|(d, _)| d.0).collect();
        set.begin_batch(TimeUs(20));
        for &d in pressed {
            set.packet(&press(d));
        }
        set.end_batch(TimeUs(21));
        let recorded = readers
            .iter_mut()
            .zip(&sources)
            .filter_map(|(r, &d)| r.pop().map(|_| d))
            .collect();
        (sources, recorded)
    }

    #[test]
    fn only_the_configured_controller_takes_part() {
        let found: [&[(u64, HidProduct)]; 2] = [
            &[
                (10, GAMEPAD),
                (11, OTHER_FUNCTION),
                (12, CONFIGURED),
                (13, CONFIGURED),
            ],
            &[
                (13, CONFIGURED),
                (12, CONFIGURED),
                (11, OTHER_FUNCTION),
                (10, GAMEPAD),
            ],
        ];
        for (controllers, first) in found.into_iter().zip([12, 13]) {
            let mut set = devices(controllers);
            assert!(take_part(&mut set, &recorded(Some(CONFIGURED))));
            let (sources, pressed) = play(&mut set, &[10, 11, 12, 13]);
            assert_eq!(sources, [first, 1, 2]);
            assert_eq!(pressed, [first]);
            assert!(!set.source_limited());
        }
    }

    #[test]
    fn without_the_configured_controller_only_keyboards_take_part() {
        let controllers = [(10, GAMEPAD), (11, OTHER_FUNCTION)];
        for (device, found) in [(Some(CONFIGURED), false), (None, true)] {
            let mut set = devices(&controllers);
            assert_eq!(take_part(&mut set, &recorded(device)), found);
            let (sources, pressed) = play(&mut set, &[10, 11]);
            assert_eq!(sources, [1, 2]);
            assert!(pressed.is_empty());
        }
    }

    #[test]
    fn devices_left_out_at_the_limit_are_counted() {
        let mut set = set_of(2);
        set.begin_batch(TimeUs(0));
        for d in [1, 2, 3] {
            set.connect(DeviceId(d), DeviceKind::Keyboard);
        }
        set.connect(DeviceId(10), DeviceKind::Controller);
        set.set_product(DeviceId(10), CONFIGURED);
        assert!(take_part(&mut set, &recorded(Some(CONFIGURED))));
        set.open_recording(TimeUs(1));
        assert_eq!(set.left_out(), 2);
        let sources: Vec<u64> = set.participants().map(|(d, _)| d.0).collect();
        assert_eq!(sources, [10, 1]);
        let mut set = devices(&[(10, CONFIGURED)]);
        assert!(take_part(&mut set, &recorded(Some(CONFIGURED))));
        set.open_recording(TimeUs(1));
        assert_eq!(set.left_out(), 0);
    }

    const X: ControlId = axis_control(0x01, 0x30);
    const Y: ControlId = axis_control(0x01, 0x31);

    fn hid_play(
        caps: &[AxisCap],
        scratch: ScratchConfig,
        reports: &[&[Option<i32>]],
    ) -> (Vec<u64>, Vec<String>) {
        let mut set = devices(&[(10, CONFIGURED)]);
        set.add_axes(DeviceId(10), caps);
        let mut recorded = recorded(Some(CONFIGURED));
        recorded.controller.push(X);
        recorded.scratch = scratch;
        assert!(take_part(&mut set, &recorded));
        set.open_recording(TimeUs(1));
        let layout = HidLayout {
            collection: 0,
            axes: caps,
            buttons: &[],
        };
        let mut pad = HidDevice::new(DeviceId(10), &layout);
        let capture = Capture::new();
        assert!(set.begin_batch(TimeUs(2)));
        for &axes in reports {
            let report = HidReport {
                id: 0,
                buttons: None,
                axes,
            };
            pad.report(&report, false, &capture, &mut set);
        }
        set.end_batch(TimeUs(3));
        (
            set.axis_out_of_range().collect(),
            out_of_range_warnings(&set),
        )
    }

    fn wrap(n: u32) -> ScratchConfig {
        ScratchConfig {
            wrap: Some(n),
            ..ScratchConfig::default()
        }
    }

    fn set_line(n: u64) -> String {
        format!(
            "input: source 0 reported {n} axis values outside the scratch range device.toml sets; correct it there or capture the scratch again in `tapestry keys`"
        )
    }

    fn declared_line(n: u64) -> String {
        format!(
            "input: source 0 reported {n} axis values outside the range its controller declares; set its scratch range in device.toml"
        )
    }

    #[test]
    fn axis_values_are_counted_against_the_range_conversion_uses() {
        let caps = [axis_cap(X, true, 0, 255, 8).unwrap()];
        let reports: [&[Option<i32>]; 3] = [&[Some(200)], &[Some(255)], &[Some(100)]];
        let (counts, lines) = hid_play(&caps, ScratchConfig::default(), &reports);
        assert_eq!((counts, lines.len()), (vec![0, 0, 0], 0));
        let (counts, lines) = hid_play(&caps, wrap(128), &reports);
        assert_eq!(counts, [2, 0, 0]);
        assert_eq!(lines, [set_line(2)]);
        let outside: [&[Option<i32>]; 2] = [&[Some(-5)], &[Some(300)]];
        let (counts, lines) = hid_play(&caps, ScratchConfig::default(), &outside);
        assert_eq!(counts, [2, 0, 0]);
        assert_eq!(lines, [declared_line(2)]);
        let relative = ScratchConfig {
            relative: Some(true),
            ..ScratchConfig::default()
        };
        let (counts, lines) = hid_play(&caps, relative, &outside);
        assert_eq!((counts, lines.len()), (vec![0, 0, 0], 0));
    }

    #[test]
    fn the_warning_names_the_range_the_values_fell_outside() {
        let caps = [
            axis_cap(X, true, 0, 127, 8).unwrap(),
            axis_cap(Y, true, 0, 99, 8).unwrap(),
        ];
        let reports: [&[Option<i32>]; 2] = [&[Some(200), Some(100)], &[Some(201), Some(5)]];
        let (counts, lines) = hid_play(&caps, wrap(256), &reports);
        assert_eq!(counts, [1, 0, 0]);
        assert_eq!(lines, [declared_line(1)]);
        let (counts, lines) = hid_play(&caps, wrap(64), &reports);
        assert_eq!(counts, [3, 0, 0]);
        assert_eq!(lines, [set_line(2), declared_line(1)]);
        let absolute = ScratchConfig {
            relative: Some(false),
            ..ScratchConfig::default()
        };
        let (counts, lines) = hid_play(&caps, absolute, &reports);
        assert_eq!(counts, [3, 0, 0]);
        assert_eq!(lines, [declared_line(3)]);
    }

    #[test]
    fn a_signed_field_declared_relative_keeps_its_signedness() {
        let caps = [axis_cap(X, false, -127, 127, 8).unwrap()];
        let set = ScratchConfig {
            relative: Some(false),
            ..wrap(256)
        };
        let inside: [&[Option<i32>]; 4] = [&[Some(-100)], &[Some(-128)], &[Some(127)], &[Some(5)]];
        let (counts, lines) = hid_play(&caps, set, &inside);
        assert_eq!((counts, lines.len()), (vec![0, 0, 0], 0));
        let (counts, lines) = hid_play(&caps, set, &[&[Some(-129)], &[Some(128)]]);
        assert_eq!(counts, [2, 0, 0]);
        assert_eq!(lines, [set_line(2)]);
    }
}

#[cfg(test)]
mod autoplay_tests {
    use std::sync::Arc;

    use bms_model::TimeUs;
    use eval::{ControlId, InputKind, PhysicalInputEvent, SourceId};
    use game::ScratchConfig;
    use input::{
        AUTOPLAY_DEVICE, AutoplayInput, DeviceId, DeviceKind, Packet, QpcClock, SourceConfig,
        SourceSet, Waker,
    };

    use super::{Hook, InputLink, Mode, Recorded, Reply, Request, link};
    use crate::controls::Controls;

    const MS: i64 = 1_000;
    pub(super) const LEAD_IN: TimeUs = TimeUs(1_000 * MS);
    const Z: ControlId = ControlId(0x2c);

    fn events() -> Vec<PhysicalInputEvent> {
        [(500, 1), (550, 0)]
            .map(|(ms, value)| PhysicalInputEvent {
                received: TimeUs(ms * MS),
                source: SourceId(0),
                kind: InputKind::Control { control: Z, value },
            })
            .to_vec()
    }

    pub(super) fn recorded() -> Recorded {
        Recorded {
            keyboard: vec![Z],
            controller: vec![ControlId(1)],
            controller_device: None,
            scratch: ScratchConfig::default(),
        }
    }

    pub(super) fn set() -> SourceSet {
        SourceSet::new(SourceConfig {
            max_devices: 4,
            max_sources: 4,
            max_held: 4,
            queue_capacity: 8,
            max_arrivals: 2,
        })
        .unwrap()
    }

    pub(super) fn hooked_with(
        sources: &SourceSet,
        waker: Waker,
    ) -> (Arc<Controls>, Hook, InputLink) {
        let controls = Arc::new(Controls::new(QpcClock::start()));
        controls.set_latch(sources.gate().handle());
        let (hook, link) = link(
            Arc::clone(&controls),
            Mode::Autoplay(AutoplayInput::new(events())),
            waker,
        );
        (controls, hook, link)
    }

    pub(super) fn hooked(sources: &SourceSet) -> (Arc<Controls>, Hook, InputLink) {
        hooked_with(sources, Waker::new().unwrap())
    }

    fn open(
        hook: &mut Hook,
        link: &InputLink,
        sources: &mut SourceSet,
        at: i64,
    ) -> game::Opening<input::SourceReader> {
        link.requests
            .send(Request::Open {
                lead_in: LEAD_IN,
                logic: std::thread::current(),
                recorded: recorded(),
                gate: None,
                focus: None,
            })
            .unwrap();
        hook.wake(sources, TimeUs(at));
        match link.replies.try_recv().unwrap() {
            Reply::Opened(o, _) => o,
            Reply::Closed(..) | Reply::Deferred => panic!("an open is answered by an opening"),
        }
    }

    fn close(hook: &mut Hook, link: &InputLink, sources: &mut SourceSet, at: i64) {
        link.requests.send(Request::Close).unwrap();
        hook.wake(sources, TimeUs(at));
        assert!(matches!(link.replies.try_recv(), Ok(Reply::Closed(..))));
    }

    #[test]
    fn autoplay_hook_keeps_the_focus_latch_across_plays() {
        let mut sources = set();
        let (controls, mut hook, link) = hooked(&sources);
        for play in 0..2_i64 {
            let t = play * 10_000 * MS;
            controls.focus(true);
            let _opening = open(&mut hook, &link, &mut sources, t);
            hook.wake(&mut sources, TimeUs(t + MS));
            assert!(!link.tripped(), "play {play}");
            controls.focus(false);
            hook.wake(&mut sources, TimeUs(t + 2 * MS));
            assert!(link.tripped(), "play {play}");
            close(&mut hook, &link, &mut sources, t + 3 * MS);
        }
    }

    #[test]
    fn autoplay_hook_sees_a_focus_loss_after_recording_closes() {
        let mut sources = set();
        let (controls, mut hook, link) = hooked(&sources);
        for play in 0..2_i64 {
            let t = play * 10_000 * MS;
            controls.focus(true);
            let _opening = open(&mut hook, &link, &mut sources, t);
            hook.wake(&mut sources, TimeUs(t + 2_000 * MS));
            close(&mut hook, &link, &mut sources, t + 2_001 * MS);
            assert!(!link.tripped(), "play {play}");
            controls.focus(false);
            hook.wake(&mut sources, TimeUs(t + 2_002 * MS));
            assert!(link.tripped(), "play {play}");
        }
    }

    #[test]
    fn autoplay_hook_latches_a_play_opened_without_focus() {
        let mut sources = set();
        let (controls, mut hook, link) = hooked(&sources);
        controls.focus(false);
        let _opening = open(&mut hook, &link, &mut sources, 0);
        hook.wake(&mut sources, TimeUs(MS));
        assert!(link.tripped());
        close(&mut hook, &link, &mut sources, 2 * MS);
        controls.focus(true);
        let _opening = open(&mut hook, &link, &mut sources, 3 * MS);
        hook.wake(&mut sources, TimeUs(4 * MS));
        assert!(!link.tripped());
    }

    #[test]
    fn autoplay_hook_takes_only_the_generated_source() {
        let mut sources = set();
        sources.begin_batch(TimeUs(0));
        sources.connect(DeviceId(1), DeviceKind::Keyboard);
        sources.set_recorded(DeviceId(1), vec![Z]);
        sources.connect(DeviceId(10), DeviceKind::Controller);
        sources.set_recorded(DeviceId(10), vec![ControlId(1)]);
        sources.end_batch(TimeUs(0));
        let (_controls, mut hook, link) = hooked(&sources);
        let mut opening = open(&mut hook, &link, &mut sources, 0);
        assert_eq!(opening.kinds, [DeviceKind::Keyboard]);
        let participants: Vec<_> = sources.participants().map(|(d, _)| d).collect();
        assert_eq!(participants, [AUTOPLAY_DEVICE]);
        sources.begin_batch(TimeUs(200 * MS));
        sources.packet(&Packet {
            device: DeviceId(1),
            control: Z,
            value: 1,
            background: false,
        });
        sources.end_batch(TimeUs(200 * MS));
        hook.wake(&mut sources, TimeUs(1_600 * MS));
        let reader = &mut opening.readers[0];
        let mut got = Vec::new();
        while let Some(e) = reader.pop() {
            got.push(e.received);
        }
        assert_eq!(got, [TimeUs(500 * MS), TimeUs(550 * MS)]);
    }

    #[cfg(feature = "dev-tools")]
    fn switched() -> SourceConfig {
        SourceConfig {
            max_devices: 4,
            max_sources: 4,
            max_held: 4,
            queue_capacity: 8,
            max_arrivals: 2,
        }
    }

    #[cfg(feature = "dev-tools")]
    fn full_set() -> SourceSet {
        let mut sources = set();
        sources.begin_batch(TimeUs(0));
        for d in 1..=4 {
            sources.connect(DeviceId(d), DeviceKind::Keyboard);
        }
        sources.end_batch(TimeUs(0));
        sources
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_switch_starts_over_and_keeps_the_latch() {
        let mut sources = full_set();
        let (controls, mut hook, link) = hooked(&sources);
        link.switch(Mode::Autoplay(AutoplayInput::new(events())), switched());
        hook.wake(&mut sources, TimeUs(0));
        assert_eq!(sources.devices().count(), 0);
        let opening = open(&mut hook, &link, &mut sources, MS);
        assert_eq!(opening.kinds, [DeviceKind::Keyboard]);
        let participants: Vec<_> = sources.participants().map(|(d, _)| d).collect();
        assert_eq!(participants, [AUTOPLAY_DEVICE]);
        controls.focus(false);
        hook.wake(&mut sources, TimeUs(2 * MS));
        assert!(link.tripped());
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn without_a_switch_a_full_set_leaves_autoplay_out() {
        let mut sources = full_set();
        let (_controls, mut hook, link) = hooked(&sources);
        let opening = open(&mut hook, &link, &mut sources, MS);
        assert!(opening.kinds.is_empty());
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_switch_while_recording_is_ignored() {
        let mut sources = set();
        let (_controls, mut hook, link) = hooked(&sources);
        let _opening = open(&mut hook, &link, &mut sources, 0);
        link.switch(Mode::Autoplay(AutoplayInput::new(Vec::new())), switched());
        hook.wake(&mut sources, TimeUs(MS));
        assert_eq!(
            sources.participants().map(|(d, _)| d).collect::<Vec<_>>(),
            [AUTOPLAY_DEVICE]
        );
        assert!(matches!(&hook.mode, Mode::Autoplay(a) if a.fed() == 0));
        hook.wake(&mut sources, TimeUs(1_600 * MS));
        assert!(matches!(&hook.mode, Mode::Autoplay(a) if a.fed() == 2));
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_failed_link_sends_no_switch() {
        let mut sources = full_set();
        let (_controls, mut hook, link) = hooked(&sources);
        let _ = link.state.failed.set(game::InputWaitError::Timeout);
        link.switch(Mode::Autoplay(AutoplayInput::new(events())), switched());
        hook.wake(&mut sources, TimeUs(0));
        assert_eq!(sources.devices().count(), 4);
    }
}

#[cfg(test)]
mod link_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use bms_model::TimeUs;
    use game::{InputWaitError, ScratchConfig};
    use input::hid::HidProduct;
    use input::{DeviceId, DeviceKind, QpcClock, SourceSet};

    use super::autoplay_tests::{LEAD_IN, hooked, recorded, set};
    use super::{Hook, Mode, Recorded, Reply, Request, link};
    use crate::controls::Controls;

    const SHORT: Duration = Duration::from_millis(100);

    struct Waker {
        stop: Arc<AtomicBool>,
        stuck: Arc<AtomicBool>,
        paused: Arc<AtomicBool>,
        wakes: Arc<AtomicU64>,
        handle: JoinHandle<Hook>,
    }

    impl Waker {
        fn spawn(mut hook: Hook, mut sources: SourceSet) -> Self {
            let stop = Arc::new(AtomicBool::new(false));
            let stuck = Arc::new(AtomicBool::new(false));
            let paused = Arc::new(AtomicBool::new(false));
            let wakes = Arc::new(AtomicU64::new(0));
            let (s, k, p, w) = (
                Arc::clone(&stop),
                Arc::clone(&stuck),
                Arc::clone(&paused),
                Arc::clone(&wakes),
            );
            let handle = std::thread::spawn(move || {
                let begun = Instant::now();
                let mut now = 0;
                while !s.load(Ordering::Acquire) && begun.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(Duration::from_millis(1));
                    if k.load(Ordering::Acquire) {
                        p.store(true, Ordering::Release);
                    } else {
                        p.store(false, Ordering::Release);
                        now += 1_000;
                        hook.wake(&mut sources, TimeUs(now));
                        w.fetch_add(1, Ordering::AcqRel);
                    }
                }
                hook
            });
            Self {
                stop,
                stuck,
                paused,
                wakes,
                handle,
            }
        }

        fn pause(&self) {
            self.paused.store(false, Ordering::Release);
            self.stuck.store(true, Ordering::Release);
            let begun = Instant::now();
            while !self.paused.load(Ordering::Acquire) {
                assert!(begun.elapsed() < Duration::from_secs(5), "not paused");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn resume(&self) {
            self.stuck.store(false, Ordering::Release);
        }

        fn two_more_wakes(&self) {
            let from = self.wakes.load(Ordering::Acquire);
            let begun = Instant::now();
            while self.wakes.load(Ordering::Acquire) < from + 2 {
                assert!(begun.elapsed() < Duration::from_secs(5), "no wakes");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn stop(self) -> Hook {
            self.stop.store(true, Ordering::Release);
            self.handle.join().unwrap()
        }
    }

    fn open_request() -> Request {
        Request::Open {
            lead_in: LEAD_IN,
            logic: std::thread::current(),
            recorded: recorded(),
            gate: None,
            focus: None,
        }
    }

    #[test]
    fn open_after_the_hook_is_gone_is_an_error() {
        let sources = set();
        let (_controls, hook, mut link) = hooked(&sources);
        drop(hook);
        for _ in 0..2 {
            assert_eq!(link.open(open_request()).err(), Some(InputWaitError::Gone));
            assert_eq!(link.close().err(), Some(InputWaitError::Gone));
        }
        assert_eq!(link.failure(), Some(InputWaitError::Gone));
    }

    #[test]
    fn an_unanswered_close_times_out_and_the_link_stays_failed() {
        let sources = set();
        let (_controls, hook, mut link) = hooked(&sources);
        let waker = Waker::spawn(hook, sources);
        // A loaded machine can run the thread late: only the close below,
        // which nothing answers, gets the short bound.
        link.timeout = Duration::from_secs(60);
        assert!(link.open(open_request()).is_ok());
        assert_eq!(link.failure(), None);
        link.timeout = SHORT;
        waker.pause();
        // Measured on the awake clock the bound is kept on, which moves in
        // timer ticks and can reach it just before the wall clock does.
        let begun = link.awake_now();
        assert_eq!(link.close().err(), Some(InputWaitError::Timeout));
        let waited = link.awake_now().saturating_sub(begun);
        assert!(waited >= SHORT, "{waited:?}");
        waker.resume();
        waker.two_more_wakes();
        assert_eq!(
            link.open(open_request()).err(),
            Some(InputWaitError::Timeout)
        );
        assert_eq!(link.failure(), Some(InputWaitError::Timeout));
        assert!(matches!(link.replies.try_recv(), Ok(Reply::Closed(..))));
        waker.two_more_wakes();
        assert!(link.replies.try_recv().is_err());
        drop(waker.stop());
    }

    #[test]
    fn a_handshake_across_a_suspend_is_answered_and_not_poisoned() {
        let sources = set();
        let (_controls, hook, mut link) = hooked(&sources);
        link.timeout = SHORT;
        link.awake = || Duration::ZERO;
        let waker = Waker::spawn(hook, sources);
        waker.pause();
        let begun = Instant::now();
        let stuck = Arc::clone(&waker.stuck);
        let resume = std::thread::spawn(move || {
            std::thread::sleep(SHORT * 4);
            stuck.store(false, Ordering::Release);
        });
        assert!(link.open(open_request()).is_ok());
        assert!(begun.elapsed() >= SHORT * 4, "{:?}", begun.elapsed());
        assert_eq!(link.failure(), None);
        resume.join().unwrap();
        assert!(link.close().is_ok());
        drop(waker.stop());
    }

    #[test]
    fn an_unanswered_abort_close_times_out_and_its_late_answer_is_never_read() {
        let sources = set();
        let (_controls, hook, mut link) = hooked(&sources);
        let waker = Waker::spawn(hook, sources);
        link.timeout = Duration::from_secs(60);
        assert!(link.open(open_request()).is_ok());
        link.timeout = SHORT;
        waker.pause();
        assert_eq!(link.abort_close().err(), Some(InputWaitError::Timeout));
        waker.resume();
        waker.two_more_wakes();
        assert_eq!(link.abort_close().err(), Some(InputWaitError::Timeout));
        assert_eq!(link.hand_off().err(), Some(InputWaitError::Timeout));
        assert_eq!(link.close().err(), Some(InputWaitError::Timeout));
        assert_eq!(link.failure(), Some(InputWaitError::Timeout));
        assert!(link.handed.pop().is_ok());
        waker.two_more_wakes();
        assert!(link.handed.pop().is_err());
        assert!(link.replies.try_recv().is_err());
        drop(waker.stop());
    }

    #[test]
    fn an_abort_close_after_the_hook_is_gone_is_an_error() {
        let sources = set();
        let (_controls, hook, mut link) = hooked(&sources);
        drop(hook);
        for _ in 0..2 {
            assert_eq!(link.abort_close().err(), Some(InputWaitError::Gone));
        }
        assert_eq!(link.failure(), Some(InputWaitError::Gone));
    }

    #[test]
    fn an_abort_close_across_a_suspend_is_answered_and_not_poisoned() {
        let sources = set();
        let (_controls, hook, mut link) = hooked(&sources);
        let waker = Waker::spawn(hook, sources);
        link.timeout = Duration::from_secs(60);
        assert!(link.open(open_request()).is_ok());
        link.timeout = SHORT;
        link.awake = || Duration::ZERO;
        waker.pause();
        let begun = Instant::now();
        let stuck = Arc::clone(&waker.stuck);
        let resume = std::thread::spawn(move || {
            std::thread::sleep(SHORT * 4);
            stuck.store(false, Ordering::Release);
        });
        assert!(link.abort_close().is_ok());
        assert!(begun.elapsed() >= SHORT * 4, "{:?}", begun.elapsed());
        assert_eq!(link.failure(), None);
        resume.join().unwrap();
        assert!(link.close().is_ok());
        drop(waker.stop());
    }

    #[test]
    fn a_dropped_hook_is_seen_as_gone() {
        let sources = set();
        let (_controls, hook, link) = hooked(&sources);
        assert_eq!(link.failure(), None);
        let panicked = std::thread::spawn(move || {
            let _hook = hook;
            panic!("the input thread panics");
        })
        .join();
        assert!(panicked.is_err());
        assert_eq!(link.failure(), Some(InputWaitError::Gone));
    }

    #[test]
    fn the_open_reply_carries_the_console_lines() {
        let mut sources = set();
        sources.begin_batch(TimeUs(0));
        sources.connect(DeviceId(1), DeviceKind::Keyboard);
        sources.end_batch(TimeUs(0));
        let controls = Arc::new(Controls::new(QpcClock::start()));
        controls.set_latch(sources.gate().handle());
        let (mut hook, link) = link(
            Arc::clone(&controls),
            Mode::Clock,
            input::Waker::new().unwrap(),
        );
        let recorded = Recorded {
            controller_device: Some(HidProduct {
                vendor_id: 0x1A2B,
                product_id: 0x3C4D,
                interface: None,
            }),
            scratch: ScratchConfig::default(),
            ..recorded()
        };
        link.requests
            .send(Request::Open {
                lead_in: LEAD_IN,
                logic: std::thread::current(),
                recorded,
                gate: None,
                focus: None,
            })
            .unwrap();
        hook.wake(&mut sources, TimeUs(1_000));
        let Ok(Reply::Opened(_, lines)) = link.replies.try_recv() else {
            panic!("an open is answered by an opening");
        };
        assert_eq!(
            lines,
            [
                "input: the controller set up in `tapestry keys` is not connected; this play uses the keyboard bindings only"
            ]
        );
    }
}

#[cfg(test)]
mod wake_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use input::{ClockedThread, Phase, QpcClock, SourceSet, Waker};

    use super::autoplay_tests::{LEAD_IN, hooked_with, recorded, set};
    use super::{Hook, InputLink, Request};

    #[derive(Default)]
    struct Wakes {
        count: AtomicU64,
        first_idle: AtomicU64,
        first_open: AtomicU64,
        opened_from_idle: AtomicBool,
    }

    fn spawn(mut hook: Hook, sources: SourceSet, waker: &Waker) -> (ClockedThread, Arc<Wakes>) {
        let wakes = Arc::new(Wakes::default());
        let counted = Arc::clone(&wakes);
        let mut previous = None;
        let thread = ClockedThread::spawn(QpcClock::start(), sources, waker, move |s, now| {
            let n = counted.count.fetch_add(1, Ordering::AcqRel) + 1;
            let phase = hook.wake(s, now);
            match phase {
                Phase::Idle => {
                    let _ = counted.first_idle.compare_exchange(
                        0,
                        n,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                }
                Phase::Open if counted.first_open.load(Ordering::Acquire) == 0 => {
                    counted
                        .opened_from_idle
                        .store(previous == Some(Phase::Idle), Ordering::Release);
                    counted.first_open.store(n, Ordering::Release);
                }
                _ => {}
            }
            previous = Some(phase);
            phase
        })
        .unwrap();
        (thread, wakes)
    }

    fn open(link: &mut InputLink) {
        let opened = link.open(Request::Open {
            lead_in: LEAD_IN,
            logic: std::thread::current(),
            recorded: recorded(),
            gate: None,
            focus: None,
        });
        assert!(opened.is_ok());
    }

    fn until(f: impl Fn() -> bool) -> bool {
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(5) {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }

    fn settles(wakes: &AtomicU64) {
        assert!(until(|| {
            let before = wakes.load(Ordering::Acquire);
            std::thread::sleep(Duration::from_millis(50));
            wakes.load(Ordering::Acquire) == before
        }));
    }

    #[test]
    fn request_wakes_the_idle_thread() {
        let sources = set();
        let waker = Waker::new().unwrap();
        let (_controls, hook, mut link) = hooked_with(&sources, waker.clone());
        let (thread, wakes) = spawn(hook, sources, &waker);
        link.requests.send(Request::Idle).unwrap();
        assert!(until(|| wakes.first_idle.load(Ordering::Acquire) != 0));
        let idle = wakes.first_idle.load(Ordering::Acquire);
        open(&mut link);
        assert!(until(|| wakes.first_open.load(Ordering::Acquire) != 0));
        assert!(wakes.first_open.load(Ordering::Acquire) > idle);
        assert!(
            wakes.opened_from_idle.load(Ordering::Acquire),
            "an idle thread, which arms no timer, served the open"
        );
        let from = wakes.count.load(Ordering::Acquire);
        assert!(until(|| wakes.count.load(Ordering::Acquire) >= from + 10));
        let report = thread.stop().unwrap();
        assert!(report.causes.event >= 1, "{:?}", report.causes);
    }

    #[test]
    fn focus_loss_in_the_tail_without_input_ends_the_tail() {
        let sources = set();
        let waker = Waker::new().unwrap();
        let (controls, hook, mut link) = hooked_with(&sources, waker.clone());
        let (thread, _) = spawn(hook, sources, &waker);
        open(&mut link);
        assert!(link.close().is_ok());
        assert!(!link.tripped());
        controls.focus(false);
        assert!(until(|| link.tripped()));
        thread.stop().unwrap();
    }

    #[test]
    fn a_focus_loss_wakes_an_idle_input_thread() {
        let sources = set();
        let waker = Waker::new().unwrap();
        let (controls, hook, link) = hooked_with(&sources, waker.clone());
        controls.set_waker(waker.clone());
        let (thread, wakes) = spawn(hook, sources, &waker);
        link.idle();
        settles(&wakes.count);
        let from = wakes.count.load(Ordering::Acquire);
        controls.focus(false);
        assert!(until(|| link.tripped()));
        assert_eq!(wakes.count.load(Ordering::Acquire), from + 1);
        let report = thread.stop().unwrap();
        assert!(report.causes.heartbeat <= 2, "{:?}", report.causes);
    }
}

#[cfg(test)]
mod menu_tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use bms_model::TimeUs;
    use eval::ControlId;
    use game::{KeyConfig, LaneKey, ScratchConfig};
    use input::hid::{HidDevice, HidLayout, HidProduct, HidReport, axis_cap, axis_control};
    use input::{
        Capture, DeviceId, DeviceKind, MenuEvent, MenuReceiver, QpcClock, SourceConfig, SourceSet,
        Waker,
    };

    use super::{Hook, InputLink, Mode, Recorded, Reply, Request, link};
    use crate::controls::Controls;
    use crate::select::menu_bindings;

    const PAD: HidProduct = HidProduct {
        vendor_id: 0x1A2B,
        product_id: 0x3C4D,
        interface: None,
    };
    const X: ControlId = axis_control(0x01, 0x30);

    type Reports<'a> = &'a [(&'a [u16], Option<i32>)];

    fn keys() -> KeyConfig {
        let mut lanes: Vec<LaneKey> = (1..=7)
            .map(|n| LaneKey {
                control: u32::from(n),
                lane: n,
            })
            .collect();
        lanes.push(LaneKey {
            control: X.0,
            lane: 0,
        });
        KeyConfig {
            lanes,
            retry: None,
            quit: None,
            ..KeyConfig::default()
        }
    }

    struct Rig {
        controls: Arc<Controls>,
        hook: Hook,
        link: InputLink,
        sources: SourceSet,
        pad: HidDevice,
        capture: Capture,
        menu: MenuReceiver,
        now: i64,
    }

    impl Rig {
        fn new() -> Self {
            Self::with(ScratchConfig::default())
        }

        fn with(scratch: ScratchConfig) -> Self {
            Self::configured(&keys(), scratch)
        }

        fn configured(keys: &KeyConfig, scratch: ScratchConfig) -> Self {
            let mut sources = SourceSet::new(SourceConfig {
                max_devices: 4,
                max_sources: 4,
                max_held: 16,
                queue_capacity: 64,
                max_arrivals: 2,
            })
            .unwrap();
            let caps = [axis_cap(X, true, 0, 255, 8).unwrap()];
            sources.begin_batch(TimeUs(0));
            sources.connect(DeviceId(10), DeviceKind::Controller);
            sources.set_product(DeviceId(10), PAD);
            sources.add_axes(DeviceId(10), &caps);
            sources.end_batch(TimeUs(0));
            let bindings = menu_bindings(keys, Some(PAD), &scratch).unwrap();
            let (tap, menu) = input::menu_queue(bindings);
            sources.set_menu(tap);
            let controls = Arc::new(Controls::new(QpcClock::start()));
            controls.set_latch(sources.gate().handle());
            controls.set_game(std::thread::current());
            let (hook, link) = link(Arc::clone(&controls), Mode::Clock, Waker::new().unwrap());
            let layout = HidLayout {
                collection: 0,
                axes: &caps,
                buttons: &[],
            };
            Self {
                controls,
                hook,
                link,
                sources,
                pad: HidDevice::new(DeviceId(10), &layout),
                capture: Capture::new(),
                menu,
                now: 1_000,
            }
        }

        fn wake(&mut self) {
            self.now += 1_000;
            self.hook.wake(&mut self.sources, TimeUs(self.now));
        }

        fn wake_at(&mut self, at: i64) {
            self.now = at;
            self.hook.wake(&mut self.sources, TimeUs(self.now));
        }

        fn batch(&mut self, reports: Reports<'_>, background: bool) {
            self.now += 1_000;
            self.sources.begin_batch(TimeUs(self.now));
            for &(buttons, x) in reports {
                let axes = [x];
                let report = HidReport {
                    id: 0,
                    buttons: Some(buttons),
                    axes: &axes,
                };
                self.pad
                    .report(&report, background, &self.capture, &mut self.sources);
            }
            self.sources.end_batch(TimeUs(self.now));
            self.wake();
        }

        fn ask(&mut self, request: Request) -> Option<Reply> {
            self.link.requests.send(request).unwrap();
            self.wake();
            self.link.replies.try_recv().ok()
        }

        fn idle(&mut self) {
            assert!(self.ask(Request::Idle).is_none());
        }

        fn open(&mut self) {
            let recorded = Recorded {
                keyboard: Vec::new(),
                controller: keys().recorded(),
                controller_device: Some(PAD),
                scratch: ScratchConfig::default(),
            };
            let reply = self.ask(Request::Open {
                lead_in: TimeUs(1_000_000),
                logic: std::thread::current(),
                recorded,
                gate: None,
                focus: None,
            });
            assert!(matches!(reply, Some(Reply::Opened(..))));
        }

        fn events(&mut self) -> Vec<MenuEvent> {
            std::iter::from_fn(|| self.menu.pop()).collect()
        }

        fn unparks(&mut self, reports: Reports<'_>) -> bool {
            std::thread::park_timeout(Duration::ZERO);
            self.batch(reports, false);
            let begun = Instant::now();
            std::thread::park_timeout(Duration::from_secs(5));
            begun.elapsed() < Duration::from_secs(1)
        }
    }

    fn presses(buttons: &[u16]) -> Vec<(&[u16], Option<i32>)> {
        buttons
            .iter()
            .flat_map(|b| [(std::slice::from_ref(b), None), (&[][..], None)])
            .collect()
    }

    #[test]
    fn menu_events_from_bound_controls() {
        use MenuEvent::{Down, Key, Up};
        let mut rig = Rig::new();
        rig.idle();
        assert!(rig.unparks(&presses(&[1, 2, 3, 4, 5, 6, 7, 9])));
        assert_eq!(
            rig.events(),
            [Key(1), Key(2), Key(3), Key(4), Key(5), Key(6), Key(7)]
        );
        let turns: Reports<'_> = &[
            (&[], Some(100)),
            (&[], Some(102)),
            (&[], Some(103)),
            (&[], Some(101)),
            (&[], Some(100)),
        ];
        assert!(rig.unparks(turns));
        assert_eq!(rig.events(), [Down, Up]);
    }

    #[test]
    fn a_reversed_scratch_axis_scrolls_every_menu_the_other_way() {
        use crate::result_input::{Owner, ResultInput};
        use crate::select::MenuQueue;
        use game::{MenuCommand, PracticeInput};

        let higher_then_lower: Reports<'_> =
            &[(&[], Some(100)), (&[], Some(102)), (&[], Some(100))];
        let mut rig = Rig::new();
        rig.idle();
        rig.batch(higher_then_lower, false);
        assert_eq!(rig.events(), [MenuEvent::Down, MenuEvent::Up]);

        let reversed = ScratchConfig {
            menu_reversed: true,
            ..ScratchConfig::default()
        };
        let mut rig = Rig::with(reversed);
        rig.idle();
        rig.batch(higher_then_lower, false);
        assert_eq!(rig.events(), [MenuEvent::Up, MenuEvent::Down]);
        let (_, spare) = input::menu_queue(menu_bindings(&keys(), Some(PAD), &reversed).unwrap());
        let pad = std::mem::replace(&mut rig.menu, spare);
        let mut menus = ResultInput::new(Arc::new(MenuQueue::default()), Some(pad));
        menus.take_over(Owner::Result);
        rig.batch(higher_then_lower, false);
        let result: Vec<_> = std::iter::from_fn(|| menus.take()).collect();
        assert_eq!(result, [MenuCommand::PrevPreset, MenuCommand::NextPreset]);
        menus.take_over(Owner::Practice);
        rig.batch(higher_then_lower, false);
        let practice: Vec<_> = std::iter::from_fn(|| menus.take_practice()).collect();
        assert_eq!(practice, [PracticeInput::Up, PracticeInput::Down]);
    }

    #[test]
    fn a_held_scratch_button_repeats_through_the_hook() {
        use input::{MENU_REPEAT_DELAY, MENU_REPEAT_INTERVAL};
        let (delay, interval) = (MENU_REPEAT_DELAY.0, MENU_REPEAT_INTERVAL.0);
        let mut config = keys();
        config.lanes.retain(|k| k.lane != 0);
        config
            .lanes
            .extend([8, 9].map(|control| LaneKey { control, lane: 0 }));
        let mut rig = Rig::configured(&config, ScratchConfig::default());
        rig.idle();
        rig.batch(&[(&[8], None)], false);
        rig.batch(&[(&[], None)], false);
        assert_eq!(rig.sources.next_due(), None);
        rig.wake_at(rig.now + 4 * delay);
        assert_eq!(rig.events(), [MenuEvent::Up]);
        rig.batch(&[(&[9], None)], false);
        let pressed = rig.now - 1_000;
        assert_eq!(rig.events(), [MenuEvent::Down]);
        for k in 0..3 {
            let due = pressed + delay + k * interval;
            assert_eq!(rig.sources.next_due(), Some(TimeUs(due)), "repeat {k}");
            rig.wake_at(due - 1);
            assert_eq!(rig.events(), [], "repeat {k} early");
            std::thread::park_timeout(Duration::ZERO);
            rig.wake_at(due);
            let begun = Instant::now();
            std::thread::park_timeout(Duration::from_secs(5));
            assert!(begun.elapsed() < Duration::from_secs(1), "repeat {k} woke");
            let keys: Vec<_> = rig
                .events()
                .into_iter()
                .map(crate::select::event_key)
                .collect();
            assert_eq!(keys, [crate::select::MenuKey::Down], "repeat {k}");
        }
        rig.batch(&[(&[], None)], false);
        assert_eq!(rig.sources.next_due(), None);
        rig.wake_at(rig.now + 4 * delay);
        assert_eq!(rig.events(), []);
    }

    #[test]
    fn no_menu_events_while_recording() {
        let mut rig = Rig::new();
        let press = presses(&[1]);
        rig.batch(&press, false);
        assert_eq!(rig.events(), []);
        rig.idle();
        rig.open();
        rig.batch(&press, false);
        rig.batch(&[(&[], Some(10)), (&[], Some(20))], false);
        assert_eq!(rig.events(), []);
        assert!(matches!(rig.ask(Request::Close), Some(Reply::Closed(..))));
        rig.batch(&press, false);
        rig.batch(&[(&[], Some(30)), (&[], Some(40))], false);
        assert_eq!(rig.events(), []);
        rig.idle();
        rig.batch(&press, false);
        assert_eq!(rig.events(), [MenuEvent::Key(1)]);
    }

    #[test]
    fn background_packets_never_reach_the_menu() {
        let mut rig = Rig::new();
        rig.idle();
        let press = presses(&[1]);
        rig.batch(&press, true);
        rig.batch(&[(&[], Some(10)), (&[], Some(20))], true);
        assert_eq!(rig.events(), []);
        rig.controls.focus(false);
        rig.wake();
        rig.batch(&press, false);
        assert_eq!(rig.events(), []);
        rig.controls.focus(true);
        rig.wake();
        rig.batch(&press, false);
        assert_eq!(rig.events(), [MenuEvent::Key(1)]);
    }
}

#[cfg(test)]
mod gate_tests {
    use std::sync::Arc;

    use bms_model::TimeUs;
    use eval::{ControlId, InputKind, SourceId};
    use input::{
        AdjustmentBindings, DeviceId, DeviceKind, GatePhase, Packet, QpcClock, SourceConfig,
        SourceSet, StartGate, TapControl, Waker, adjustment_queue,
    };

    use super::autoplay_tests::{LEAD_IN, recorded};
    use super::{Hook, InputLink, Mode, Reply, Request, link};
    use crate::controls::Controls;

    const MS: i64 = 1_000;
    const Q: ControlId = ControlId(0x10);
    const Z: ControlId = ControlId(0x2c);

    fn packet(device: u64, control: ControlId, value: i32) -> Packet {
        Packet {
            device: DeviceId(device),
            control,
            value,
            background: false,
        }
    }

    fn rig() -> (SourceSet, Hook, InputLink, StartGate) {
        let mut sources = SourceSet::new(SourceConfig {
            max_devices: 4,
            max_sources: 4,
            max_held: 4,
            queue_capacity: 16,
            max_arrivals: 4,
        })
        .unwrap();
        sources.begin_batch(TimeUs(0));
        sources.connect(DeviceId(1), DeviceKind::Keyboard);
        sources.connect(DeviceId(2), DeviceKind::Keyboard);
        sources.end_batch(TimeUs(1));
        let controls = Arc::new(Controls::new(QpcClock::start()));
        controls.set_latch(sources.gate().handle());
        let (hook, link) = link(controls, Mode::Clock, Waker::new().unwrap());
        let (tap, _rx) = adjustment_queue(AdjustmentBindings {
            controls: vec![(TapControl::Key(Q), 0)],
            latched: 1,
            ..AdjustmentBindings::default()
        })
        .unwrap();
        let gate = tap.start_gate();
        link.tap(tap);
        (sources, hook, link, gate)
    }

    fn batch(hook: &mut Hook, sources: &mut SourceSet, at: i64, packets: &[Packet]) {
        sources.begin_batch(TimeUs(at * MS));
        for p in packets {
            sources.packet(p);
        }
        sources.end_batch(TimeUs(at * MS + 1));
        hook.wake(sources, TimeUs(at * MS + 1));
    }

    fn open(
        hook: &mut Hook,
        link: &InputLink,
        sources: &mut SourceSet,
        at: i64,
    ) -> Option<game::Opening<input::SourceReader>> {
        link.requests
            .send(Request::Open {
                lead_in: LEAD_IN,
                logic: std::thread::current(),
                recorded: recorded(),
                gate: Some(1),
                focus: None,
            })
            .unwrap();
        batch(hook, sources, at, &[]);
        match link.replies.try_recv().unwrap() {
            Reply::Opened(o, _) => Some(o),
            Reply::Deferred => None,
            Reply::Closed(..) => panic!("an open is answered by an opening"),
        }
    }

    fn tuning_rig() -> (SourceSet, Hook, InputLink, Arc<Controls>) {
        let mut sources = SourceSet::new(SourceConfig {
            max_devices: 4,
            max_sources: 4,
            max_held: 4,
            queue_capacity: 16,
            max_arrivals: 4,
        })
        .unwrap();
        sources.begin_batch(TimeUs(0));
        sources.connect(DeviceId(1), DeviceKind::Keyboard);
        sources.connect(DeviceId(2), DeviceKind::Keyboard);
        sources.end_batch(TimeUs(1));
        let controls = Arc::new(Controls::new(QpcClock::start()));
        controls.set_latch(sources.gate().handle());
        let (hook, link) = link(Arc::clone(&controls), Mode::Clock, Waker::new().unwrap());
        let (mut tap, _rx) = adjustment_queue(AdjustmentBindings {
            controls: vec![(TapControl::Key(Q), 0)],
            latched: 1,
            ..AdjustmentBindings::default()
        })
        .unwrap();
        tap.set_panel_roles(1, 0);
        tap.set_tuning_controls(1);
        link.tap(tap);
        (sources, hook, link, controls)
    }

    #[test]
    fn a_removed_source_leaves_only_its_own_holds() {
        let (mut sources, mut hook, _link, controls) = tuning_rig();
        let read = || controls.tuning().activity().read().unwrap().input;
        batch(&mut hook, &mut sources, 0, &[]);
        let idle = read();
        assert!(!idle.held);
        batch(&mut hook, &mut sources, 10, &[packet(1, Q, 1)]);
        let one = read();
        assert!(one.held);
        assert_eq!(one.revision, idle.revision + 1);
        assert_eq!(one.last, Some(TimeUs(10 * MS)));
        assert!(controls.tuning().snapshot().held, "the snapshot holds");
        batch(&mut hook, &mut sources, 20, &[packet(2, Q, 1)]);
        assert_eq!(read(), one);
        sources.begin_batch(TimeUs(30 * MS));
        sources.disconnect(DeviceId(1));
        sources.end_batch(TimeUs(30 * MS + 1));
        hook.wake(&mut sources, TimeUs(30 * MS + 1));
        assert_eq!(read(), one);
        assert!(controls.tuning().snapshot().held);
        sources.begin_batch(TimeUs(40 * MS));
        sources.disconnect(DeviceId(2));
        sources.end_batch(TimeUs(40 * MS + 1));
        hook.wake(&mut sources, TimeUs(40 * MS + 1));
        let none = read();
        assert!(!none.held);
        assert_eq!(none.revision, one.revision + 1);
        assert_eq!(none.last, Some(TimeUs(40 * MS)));
        let s = controls.tuning().snapshot();
        assert!(s.stable && !s.held);
        assert_eq!(s.revision.input, none.revision);
        assert_eq!(s.last_activity, Some(TimeUs(40 * MS)));
    }

    #[test]
    fn an_opening_with_a_moved_focus_generation_is_deferred() {
        let (mut sources, mut hook, link, controls) = tuning_rig();
        batch(&mut hook, &mut sources, 0, &[]);
        let closed = controls.tuning().close(1);
        assert_eq!(closed.focus_losses, 0);
        controls.focus(false);
        controls.focus(true);
        assert_eq!(controls.tuning().focus_losses(), 1);
        batch(&mut hook, &mut sources, 10, &[]);
        let ask = |focus| Request::Open {
            lead_in: LEAD_IN,
            logic: std::thread::current(),
            recorded: recorded(),
            gate: Some(1),
            focus: Some(focus),
        };
        link.requests.send(ask(closed.focus_losses)).unwrap();
        batch(&mut hook, &mut sources, 20, &[]);
        assert!(matches!(link.replies.try_recv(), Ok(Reply::Deferred)));
        assert_eq!(controls.tuning().activity().opened(), 0, "nothing opened");
        link.requests.send(ask(1)).unwrap();
        batch(&mut hook, &mut sources, 30, &[]);
        assert!(matches!(link.replies.try_recv(), Ok(Reply::Opened(..))));
        assert_eq!(controls.tuning().activity().opened(), 1);
    }

    #[test]
    fn a_focus_loss_after_the_generation_check_aborts_the_play() {
        use std::time::Duration;

        let watchdog = Duration::from_secs(
            std::env::var("TAPESTRY_TEST_WATCHDOG")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(600),
        );
        for (case, lose, back) in [
            ("kept", false, false),
            ("lost", true, false),
            ("lost and back", true, true),
        ] {
            let (mut sources, mut hook, link, controls) = tuning_rig();
            batch(&mut hook, &mut sources, 0, &[]);
            let closed = controls.tuning().close(1);
            let (reached_tx, reached) = std::sync::mpsc::channel();
            let (resume, resume_rx) = std::sync::mpsc::channel();
            link.open_gate(super::OpenGate {
                reached: reached_tx,
                resume: resume_rx,
            });
            link.requests
                .send(Request::Open {
                    lead_in: LEAD_IN,
                    logic: std::thread::current(),
                    recorded: recorded(),
                    gate: Some(1),
                    focus: Some(closed.focus_losses),
                })
                .unwrap();
            std::thread::scope(|s| {
                let opener = s.spawn(|| batch(&mut hook, &mut sources, 40, &[]));
                reached
                    .recv_timeout(watchdog)
                    .expect("the opening reached its gate");
                if lose {
                    controls.focus(false);
                }
                if back {
                    controls.focus(true);
                }
                resume.send(()).unwrap();
                opener.join().unwrap();
            });
            let Ok(Reply::Opened(mut opening, _)) = link.replies.try_recv() else {
                panic!("{case}: the opening is answered opened");
            };
            batch(&mut hook, &mut sources, 50, &[packet(1, Z, 1)]);
            assert_eq!(link.tripped(), lose, "{case}");
            let mut recorded = Vec::new();
            for reader in &mut opening.readers {
                while let Some(e) = reader.pop() {
                    recorded.push(e.received);
                }
            }
            let expected: &[TimeUs] = if lose {
                &[]
            } else {
                &[TimeUs(50 * MS - (40 * MS + 1 + LEAD_IN.0))]
            };
            assert_eq!(recorded, expected, "{case}");
        }
    }

    #[test]
    fn a_press_after_recording_opens_before_the_hook_returns_is_in_play() {
        use std::time::Duration;

        use game::Adjust;

        use crate::tuning::{Acceptance, HoldClass, KeyEvent};

        let watchdog = Duration::from_secs(
            std::env::var("TAPESTRY_TEST_WATCHDOG")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(600),
        );
        let (mut sources, mut hook, link, controls) = tuning_rig();
        batch(&mut hook, &mut sources, 0, &[]);
        let starting = controls.tuning().close(1);
        assert_eq!(
            controls.tuning().acceptance(),
            Acceptance::Closed { reopen_at: 1 }
        );
        controls.settings_key(Adjust::DisplayOffsetUp, KeyEvent::Press);
        controls.settings_key(Adjust::DisplayOffsetUp, KeyEvent::Release);
        assert_eq!(controls.tuning().get(), starting.values.unwrap());
        let (reached_tx, reached) = std::sync::mpsc::channel();
        let (resume, resume_rx) = std::sync::mpsc::channel();
        link.open_gate(super::OpenGate {
            reached: reached_tx,
            resume: resume_rx,
        });
        link.requests
            .send(Request::Open {
                lead_in: LEAD_IN,
                logic: std::thread::current(),
                recorded: recorded(),
                gate: Some(1),
                focus: None,
            })
            .unwrap();
        std::thread::scope(|s| {
            let opener = s.spawn(|| batch(&mut hook, &mut sources, 40, &[]));
            reached
                .recv_timeout(watchdog)
                .expect("the opening reached its gate");
            assert_eq!(controls.tuning().activity().opened(), 1);
            assert!(link.replies.try_recv().is_err(), "no reply yet");
            controls.settings_key(Adjust::DisplayOffsetUp, KeyEvent::Press);
            assert_eq!(controls.tuning().acceptance(), Acceptance::Open);
            assert_eq!(
                controls.tuning().held(),
                [(Adjust::DisplayOffsetUp, HoldClass::Fresh)]
            );
            assert_eq!(
                controls.tuning().get().display_offset_us,
                starting.values.unwrap().display_offset_us + 1_000
            );
            resume.send(()).unwrap();
            opener.join().unwrap();
        });
        assert!(matches!(link.replies.try_recv(), Ok(Reply::Opened(..))));
        assert_eq!(
            starting.values.unwrap().display_offset_us + 1_000,
            controls.tuning().get().display_offset_us,
            "the starting tuning kept the value before the press"
        );
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_scripted_hold_in_ready_moves_nothing() {
        let (mut sources, mut hook, _link, gate, opening) = scripted();
        for at in [-299_500, 100_000, 200_500, 1_700_000, 1_755_000] {
            hook.wake(&mut sources, script_clock(at));
            assert_eq!(gate.state().phase, GatePhase::Armed, "at {at}");
        }
        let mut readers = opening.readers;
        let fed: Vec<_> = readers
            .iter_mut()
            .flat_map(|r| std::iter::from_fn(move || r.pop()))
            .collect();
        let at = |kind| fed.iter().find(|e| e.kind == kind).map(|e| e.received);
        let key = |control, value| InputKind::Control { control, value };
        assert_eq!(at(key(Q, 1)), Some(TimeUs(-300 * MS)), "{fed:?}");
        assert_eq!(at(key(Q, 0)), Some(TimeUs(200 * MS)), "{fed:?}");
        assert_eq!(at(key(Z, 1)), Some(TimeUs(1_700 * MS)), "{fed:?}");
        assert_eq!(at(key(Z, 0)), Some(TimeUs(1_750 * MS)), "{fed:?}");
    }

    #[cfg(feature = "dev-tools")]
    const SCRIPT_OPENED: i64 = 10_000 * MS;

    #[cfg(feature = "dev-tools")]
    const fn script_clock(us: i64) -> TimeUs {
        TimeUs(SCRIPT_OPENED + LEAD_IN.0 + us)
    }

    #[cfg(feature = "dev-tools")]
    fn scripted() -> (
        SourceSet,
        Hook,
        InputLink,
        StartGate,
        game::Opening<input::SourceReader>,
    ) {
        use input::{Action, ScriptItem, ScriptedInput};

        let config = SourceConfig {
            max_devices: 4,
            max_sources: 4,
            max_held: 4,
            queue_capacity: 16,
            max_arrivals: 4,
        };
        let item = |ms: i64, action| ScriptItem {
            at: TimeUs(ms * MS),
            action,
        };
        let key = |ms, control, value| item(ms, Action::Packet(packet(1, control, value)));
        let script = ScriptedInput::new(vec![
            item(-5_000, Action::Connect(DeviceId(1), DeviceKind::Keyboard)),
            key(-300, Q, 1),
            key(200, Q, 0),
            key(1_700, Z, 1),
            key(1_750, Z, 0),
        ])
        .with_recorded(DeviceId(1), vec![Q, Z]);
        let mode = Mode::Script(Box::new(super::Script {
            log: script.clone(),
            current: script,
            sources: config.clone(),
            loading: None,
        }));
        let mut sources = SourceSet::new(config).unwrap();
        let controls = Arc::new(Controls::new(QpcClock::start()));
        controls.set_latch(sources.gate().handle());
        let (mut hook, link) = link(controls, mode, Waker::new().unwrap());
        let (tap, _rx) = adjustment_queue(AdjustmentBindings {
            controls: vec![(TapControl::Key(Q), 0)],
            latched: 1,
            ..AdjustmentBindings::default()
        })
        .unwrap();
        let gate = tap.start_gate();
        link.tap(tap);
        hook.wake(&mut sources, TimeUs(SCRIPT_OPENED - MS));
        link.requests
            .send(Request::Open {
                lead_in: LEAD_IN,
                logic: std::thread::current(),
                recorded: recorded(),
                gate: Some(1),
                focus: None,
            })
            .unwrap();
        hook.wake(&mut sources, TimeUs(SCRIPT_OPENED));
        let Ok(Reply::Opened(opening, _)) = link.replies.try_recv() else {
            panic!("the first READY did not open");
        };
        (sources, hook, link, gate, opening)
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn a_deferred_opening_keeps_the_scripts_timeline() {
        let us = |ms: &[i64]| ms.iter().map(|&m| TimeUs(m * MS)).collect::<Vec<_>>();
        assert_eq!(deferred_opening(650), us(&[1_450, 1_500]));
        assert_eq!(deferred_opening(3_120), us(&[-970]));
        assert_eq!(deferred_opening(3_200), us(&[]));
    }

    #[cfg(feature = "dev-tools")]
    fn deferred_opening(reopen: i64) -> Vec<TimeUs> {
        use input::{Action, ScriptItem, ScriptedInput};

        const LOADING: i64 = 10_000 * MS;
        let config = SourceConfig {
            max_devices: 4,
            max_sources: 4,
            max_held: 4,
            queue_capacity: 16,
            max_arrivals: 4,
        };
        let item = |ms: i64, action| ScriptItem {
            at: TimeUs(ms * MS),
            action,
        };
        let key = |ms, control, value| item(ms, Action::Packet(packet(1, control, value)));
        let script = ScriptedInput::new(vec![
            item(-5_000, Action::Connect(DeviceId(1), DeviceKind::Keyboard)),
            key(1_700, Z, 1),
            key(1_750, Z, 0),
        ])
        .with_recorded(DeviceId(1), vec![Q, Z]);
        let loading = ScriptedInput::new(vec![
            item(0, Action::Connect(DeviceId(1), DeviceKind::Keyboard)),
            key(0, Q, 1),
            key(600, Q, 0),
        ]);
        let mode = Mode::Script(Box::new(super::Script {
            log: script.clone(),
            current: script,
            sources: config.clone(),
            loading: Some(loading),
        }));
        let mut sources = SourceSet::new(config).unwrap();
        let controls = Arc::new(Controls::new(QpcClock::start()));
        controls.set_latch(sources.gate().handle());
        let (mut hook, link) = link(controls, mode, Waker::new().unwrap());
        let (tap, _rx) = adjustment_queue(AdjustmentBindings {
            controls: vec![(TapControl::Key(Q), 0)],
            latched: 1,
            ..AdjustmentBindings::default()
        })
        .unwrap();
        link.tap(tap);
        let ask = |hook: &mut Hook, sources: &mut SourceSet, ms: i64| {
            link.requests
                .send(Request::Open {
                    lead_in: LEAD_IN,
                    logic: std::thread::current(),
                    recorded: recorded(),
                    gate: Some(1),
                    focus: None,
                })
                .unwrap();
            hook.wake(sources, TimeUs(LOADING + ms * MS));
            link.replies.try_recv().unwrap()
        };
        link.loading_script(TimeUs(LOADING));
        hook.wake(&mut sources, TimeUs(LOADING));
        hook.wake(&mut sources, TimeUs(LOADING + 100 * MS));
        assert!(sources.holding());
        assert!(matches!(ask(&mut hook, &mut sources, 400), Reply::Deferred));
        hook.wake(&mut sources, TimeUs(LOADING + 610 * MS));
        assert!(!sources.holding());
        let Reply::Opened(opening, _) = ask(&mut hook, &mut sources, reopen) else {
            panic!("the opening asked again did not open");
        };
        let first_origin = LOADING + 400 * MS + LEAD_IN.0;
        let opened = LOADING + reopen * MS;
        for ms in [1_700, 1_760, 2_000] {
            let at = first_origin + ms * MS;
            if at > opened {
                hook.wake(&mut sources, TimeUs(at));
            }
        }
        let mut readers = opening.readers;
        readers
            .iter_mut()
            .flat_map(|r| std::iter::from_fn(move || r.pop()))
            .filter(|e| matches!(e.kind, InputKind::Control { control, .. } if control == Z))
            .map(|e| e.received)
            .collect()
    }

    fn pad_rig(meaning: input::PadMeaning) -> (SourceSet, Hook, Arc<Controls>) {
        let mut sources = SourceSet::new(SourceConfig {
            max_devices: 4,
            max_sources: 4,
            max_held: 4,
            queue_capacity: 16,
            max_arrivals: 4,
        })
        .unwrap();
        sources.begin_batch(TimeUs(0));
        sources.connect(DeviceId(1), DeviceKind::Keyboard);
        sources.connect(DeviceId(2), DeviceKind::Keyboard);
        sources.end_batch(TimeUs(1));
        let controls = Arc::new(Controls::new(QpcClock::start()));
        controls.quit_leaves();
        controls.set_quit_hold(300_000);
        controls.set_latch(sources.gate().handle());
        let (mut hook, link) = link(Arc::clone(&controls), Mode::Clock, Waker::new().unwrap());
        let (mut tap, _rx) = adjustment_queue(AdjustmentBindings {
            controls: vec![(TapControl::Key(Q), 0), (TapControl::Key(Z), 1)],
            latched: 0b11,
            ..AdjustmentBindings::default()
        })
        .unwrap();
        tap.set_active(true);
        tap.set_panel_roles(0b01, 0b10);
        link.tap(tap);
        hook.wake(&mut sources, TimeUs(2));
        controls.enter_pad(meaning);
        (sources, hook, controls)
    }

    #[test]
    fn the_hook_posts_the_hold_at_its_deadline() {
        let (mut sources, mut hook, controls) = pad_rig(input::PadMeaning::Leave);
        batch(&mut hook, &mut sources, 10, &[packet(1, Q, 1)]);
        batch(&mut hook, &mut sources, 20, &[packet(2, Z, 1)]);
        sources.tick_presentation(TimeUs(20 * MS + 2));
        assert_eq!(sources.next_due(), Some(TimeUs(20 * MS + 300_000)));
        hook.wake(&mut sources, TimeUs(20 * MS + 299_999));
        assert_eq!(controls.take(), None);
        hook.wake(&mut sources, TimeUs(20 * MS + 300_000));
        assert!(controls.leaving());
        assert_eq!(controls.take(), Some(game::Command::Quit));
        hook.wake(&mut sources, TimeUs(5_000 * MS));
        assert_eq!(controls.take(), None, "one quit per hold");
    }

    #[test]
    fn the_hook_posts_a_single_press_in_closing() {
        let (mut sources, mut hook, controls) = pad_rig(input::PadMeaning::Play);
        batch(&mut hook, &mut sources, 10, &[packet(1, Q, 1)]);
        controls.enter_pad(input::PadMeaning::Closing);
        batch(&mut hook, &mut sources, 20, &[packet(1, Q, 0)]);
        assert_eq!(controls.take_closing(), None, "held into Closing");
        batch(&mut hook, &mut sources, 30, &[packet(1, Q, 1)]);
        assert_eq!(controls.take_closing(), None, "nothing at the press");
        batch(&mut hook, &mut sources, 40, &[packet(1, Q, 0)]);
        assert_eq!(controls.take_closing(), Some(game::Command::Retry));
    }

    #[test]
    fn a_handoff_keeps_the_sources_until_the_close_alloc() {
        let (mut sources, mut hook, mut link, gate) = rig();
        let opening = open(&mut hook, &link, &mut sources, 10).unwrap();
        assert_eq!(gate.state().phase, GatePhase::Armed);
        let mut readers = opening.readers;
        batch(&mut hook, &mut sources, 20, &[packet(2, Z, 1)]);
        for r in &mut readers {
            while r.pop().is_some() {}
        }
        #[cfg(feature = "dev-tools")]
        {
            let control = crate::alloc_count::this_thread();
            drop(std::hint::black_box(vec![1_u8; 8]));
            assert!(
                crate::alloc_count::this_thread() > control,
                "the allocation was not counted"
            );
        }
        let count = || {
            #[cfg(feature = "dev-tools")]
            return crate::alloc_count::this_thread();
            #[cfg(not(feature = "dev-tools"))]
            0
        };
        let control = || {
            #[cfg(feature = "dev-tools")]
            {
                let before = count();
                drop(std::hint::black_box(vec![1_u8; 8]));
                assert!(count() > before, "the allocation was not counted");
            }
        };
        let mut allocated = 0;
        let (closing, asking) = std::thread::scope(|s| {
            let asked = s.spawn(|| {
                control();
                let before = count();
                let closing = link.hand_off();
                (closing, count() - before)
            });
            let mut at = 30;
            while !asked.is_finished() {
                let before = count();
                batch(&mut hook, &mut sources, at, &[]);
                allocated += count() - before;
                at += 1;
            }
            asked.join().unwrap()
        });
        let closing = closing.unwrap();
        assert_eq!(allocated, 0, "the input thread's handoff allocated");
        assert_eq!(asking, 0, "the game thread's handoff allocated");
        assert_eq!(
            closing,
            game::Closing {
                arrivals: Vec::new(),
                overflowed: false,
                source_limited: false,
                axis_out_of_range: vec![0, 0],
            }
        );
        assert!(sources.is_recording() && sources.is_handed_off());
        assert_ne!(gate.state().phase, GatePhase::Armed);
        batch(&mut hook, &mut sources, 100, &[packet(2, Z, 0)]);
        let tail: Vec<_> = readers[1].pop().into_iter().map(|e| e.kind).collect();
        assert_eq!(
            tail,
            [InputKind::Control {
                control: Z,
                value: 0
            }]
        );
        assert!(readers.iter().all(input::SourceReader::is_empty));
        link.requests.send(Request::Close).unwrap();
        batch(&mut hook, &mut sources, 110, &[]);
        assert!(matches!(link.replies.try_recv(), Ok(Reply::Closed(..))));
        assert!(!sources.is_recording());
        batch(&mut hook, &mut sources, 120, &[packet(2, Z, 1)]);
        assert!(readers.iter().all(input::SourceReader::is_empty));
    }

    fn served<R: Send>(
        hook: &mut Hook,
        sources: &mut SourceSet,
        link: &mut InputLink,
        at: i64,
        ask: impl FnOnce(&mut InputLink) -> R + Send,
    ) -> R {
        std::thread::scope(|s| {
            let asked = s.spawn(|| ask(link));
            let mut at = at;
            while !asked.is_finished() {
                batch(hook, sources, at, &[]);
                at += 1;
            }
            asked.join().unwrap()
        })
    }

    #[test]
    fn an_abort_close_is_answered_in_the_reserved_storage() {
        let (mut sources, mut hook, mut link, _gate) = rig();
        let opening = open(&mut hook, &link, &mut sources, 10).unwrap();
        let reserved = hook.handoff.as_ref().unwrap();
        let (buffer, room) = (
            reserved.closing.arrivals.as_ptr(),
            reserved.closing.arrivals.capacity(),
        );
        assert_eq!(room, 4);
        sources.begin_batch(TimeUs(20 * MS));
        for d in 3..9 {
            sources.connect(DeviceId(d), DeviceKind::Keyboard);
        }
        sources.end_batch(TimeUs(20 * MS + 1));
        hook.wake(&mut sources, TimeUs(20 * MS + 1));
        let closing = served(
            &mut hook,
            &mut sources,
            &mut link,
            30,
            InputLink::abort_close,
        );
        let closing = closing.unwrap();
        assert_eq!(closing.arrivals.as_ptr(), buffer);
        assert_eq!(
            (closing.arrivals.len(), closing.arrivals.capacity()),
            (room, room)
        );
        assert!(hook.handoff.is_none());
        assert!(sources.is_recording() && sources.is_sealed());
        assert!(link.replies.try_recv().is_err());
        drop(opening);
    }

    #[test]
    fn a_sealed_recording_pushes_nothing_and_keeps_the_held_state() {
        let (mut sources, mut hook, mut link, gate) = rig();
        let opening = open(&mut hook, &link, &mut sources, 10).unwrap();
        assert_eq!(gate.state().phase, GatePhase::Armed);
        let mut readers = opening.readers;
        batch(&mut hook, &mut sources, 20, &[packet(2, Z, 1)]);
        for r in &mut readers {
            while r.pop().is_some() {}
        }
        let closing = served(
            &mut hook,
            &mut sources,
            &mut link,
            30,
            InputLink::abort_close,
        );
        let closing = closing.unwrap();
        assert!(closing.arrivals.is_empty());
        assert!(sources.is_sealed());
        assert_ne!(gate.state().phase, GatePhase::Armed);
        batch(&mut hook, &mut sources, 100, &[packet(2, Z, 0)]);
        batch(&mut hook, &mut sources, 101, &[packet(1, Z, 1)]);
        sources.begin_batch(TimeUs(102 * MS));
        sources.connect(DeviceId(3), DeviceKind::Keyboard);
        sources.end_batch(TimeUs(102 * MS + 1));
        for i in 0..40 {
            batch(&mut hook, &mut sources, 103 + i, &[packet(1, Z, 1)]);
        }
        assert!(readers.iter().all(input::SourceReader::is_empty));
        assert_eq!(sources.participants().count(), 2);
        assert_eq!(sources.devices().count(), 3);
        link.requests.send(Request::Close).unwrap();
        batch(&mut hook, &mut sources, 200, &[]);
        match link.replies.try_recv() {
            Ok(Reply::Closed(c, lines)) => {
                assert_eq!(c.arrivals, closing.arrivals);
                assert!(!c.overflowed);
                assert!(lines.is_empty());
            }
            _ => panic!("a close is answered by a closing"),
        }
        assert!(!sources.is_recording());
        let next = open(&mut hook, &link, &mut sources, 300).unwrap();
        assert_eq!(next.start.held, [(SourceId(0), Z, 1)]);
    }

    #[test]
    fn the_final_close_after_an_abort_close_prints_the_warnings_once() {
        let (mut sources, mut hook, mut link, _gate) = rig();
        let _opening = open(&mut hook, &link, &mut sources, 10).unwrap();
        let cap =
            input::hid::axis_cap(input::hid::axis_control(0x01, 0x30), true, 0, 255, 8).unwrap();
        sources.axis_value(DeviceId(1), &cap, 300);
        sources.axis_value(DeviceId(1), &cap, -1);
        let closing = served(
            &mut hook,
            &mut sources,
            &mut link,
            20,
            InputLink::abort_close,
        );
        assert_eq!(closing.unwrap().axis_out_of_range, [2, 0]);
        assert!(link.replies.try_recv().is_err(), "the abort close printed");
        sources.axis_value(DeviceId(1), &cap, 400);
        let declared = "input: source 0 reported 2 axis values outside the range its controller declares; set its scratch range in device.toml";
        let close = |hook: &mut Hook, sources: &mut SourceSet, at| {
            link.requests.send(Request::Close).unwrap();
            batch(hook, sources, at, &[]);
            match link.replies.try_recv() {
                Ok(Reply::Closed(_, lines)) => lines,
                _ => panic!("a close is answered by a closing"),
            }
        };
        assert_eq!(close(&mut hook, &mut sources, 30), [declared]);
        assert!(!sources.is_recording());
        assert!(close(&mut hook, &mut sources, 40).is_empty());
    }

    #[cfg(feature = "dev-tools")]
    #[test]
    fn abort_close_alloc() {
        use crate::alloc_count::this_thread;
        let control = || {
            let before = this_thread();
            drop(std::hint::black_box(vec![1_u8; 8]));
            assert!(this_thread() > before, "the allocation was not counted");
        };
        let (mut sources, mut hook, mut link, _gate) = rig();
        let opening = open(&mut hook, &link, &mut sources, 10).unwrap();
        let mut readers = opening.readers;
        batch(&mut hook, &mut sources, 20, &[packet(2, Z, 1)]);
        for r in &mut readers {
            while r.pop().is_some() {}
        }
        control();
        let mut allocated = 0;
        let (closing, asking) = std::thread::scope(|s| {
            let asked = s.spawn(|| {
                control();
                let before = this_thread();
                let closing = link.abort_close();
                (closing, this_thread() - before)
            });
            let mut at = 30;
            while !asked.is_finished() {
                let before = this_thread();
                batch(&mut hook, &mut sources, at, &[packet(2, Z, 0)]);
                allocated += this_thread() - before;
                at += 1;
            }
            asked.join().unwrap()
        });
        assert!(closing.is_ok());
        assert!(sources.is_sealed());
        assert_eq!(allocated, 0, "the input thread's abort close allocated");
        assert_eq!(asking, 0, "the game thread's abort close allocated");
    }
}

#[cfg(test)]
mod panel_tests {
    use std::sync::Arc;

    use bms_model::TimeUs;
    use eval::ControlId;
    use game::{AdjustmentConfig, DeviceSettings, KeyConfigs};
    use input::hid::HidProduct;
    use input::{
        DeviceId, DeviceKind, MenuEvent, MenuReceiver, Packet, PanelLevel, QpcClock, SourceConfig,
        SourceSet, Waker,
    };

    use super::autoplay_tests::{LEAD_IN, recorded};
    use super::{Hook, InputLink, Mode, Reply, Request, link};
    use crate::controls::Controls;
    use crate::selection_skin::SkinFeed;

    const E: ControlId = ControlId(0x12);
    const W: ControlId = ControlId(0x11);
    const KEYBOARD: DeviceId = DeviceId(1);
    const PAD: DeviceId = DeviceId(7);
    const PRODUCT: HidProduct = HidProduct {
        vendor_id: 0x1A2B,
        product_id: 0x3C4D,
        interface: None,
    };

    struct Rig {
        controls: Arc<Controls>,
        hook: Hook,
        link: InputLink,
        sources: SourceSet,
        level: PanelLevel,
        menu: MenuReceiver,
        feed: SkinFeed,
        screen: crate::select::SelectScreen,
        now: i64,
    }

    impl Rig {
        fn new() -> Self {
            let mut device = DeviceSettings::default();
            device.controller.lanes = vec![
                game::LaneKey {
                    control: 1,
                    lane: 1,
                },
                game::LaneKey {
                    control: 8,
                    lane: 0,
                },
                game::LaneKey {
                    control: 2,
                    lane: 2,
                },
            ];
            device.controller_device = Some(PRODUCT.into());
            let keys = KeyConfigs::from(&device);
            let plan = AdjustmentConfig::default().plan(&keys, None, None).unwrap();
            let options =
                game::PlayOptions::new(game::HiSpeedSettings::default(), game::Covers::default())
                    .unwrap();
            let (_driver, tap, _reader) = game::AdjustDriver::new(&plan, options, 0).unwrap();
            let level = tap.panel_level();
            let mut sources = SourceSet::new(SourceConfig {
                max_devices: 4,
                max_sources: 4,
                max_held: 16,
                queue_capacity: 64,
                max_arrivals: 2,
            })
            .unwrap();
            sources.begin_batch(TimeUs(0));
            sources.connect(KEYBOARD, DeviceKind::Keyboard);
            sources.connect(PAD, DeviceKind::Controller);
            sources.set_product(PAD, PRODUCT);
            sources.end_batch(TimeUs(0));
            let bindings =
                crate::select::menu_bindings(&device.controller, Some(PRODUCT), &device.scratch)
                    .unwrap();
            let (menu_tap, menu) = input::menu_queue(bindings);
            sources.set_menu(menu_tap);
            let controls = Arc::new(Controls::new(QpcClock::start()));
            controls.set_latch(sources.gate().handle());
            controls.set_game(std::thread::current());
            sources.set_presentation_focus(controls.presentation_focus().clone());
            sources.set_adjustment(tap);
            let (hook, link) = link(Arc::clone(&controls), Mode::Clock, Waker::new().unwrap());
            let mut rig = Self {
                controls,
                hook,
                link,
                sources,
                level,
                menu,
                feed: SkinFeed::default(),
                screen: crate::select::SelectScreen::new(Vec::new()),
                now: 0,
            };
            rig.link.requests.send(Request::Idle).unwrap();
            rig.wake();
            rig.feed.enter(TimeUs(1_000));
            rig
        }

        fn wake(&mut self) {
            self.now += 1_000;
            self.hook.wake(&mut self.sources, TimeUs(self.now));
        }

        fn batch(&mut self, packets: &[(DeviceId, ControlId, i32)], background: bool) {
            self.now += 1_000;
            self.sources.begin_batch(TimeUs(self.now));
            for &(device, control, value) in packets {
                self.sources.packet(&Packet {
                    device,
                    control,
                    value,
                    background,
                });
            }
            self.sources.end_batch(TimeUs(self.now));
            self.hook.wake(&mut self.sources, TimeUs(self.now));
        }

        fn look(&mut self, at: i64) -> [Option<TimeUs>; 3] {
            self.feed.panels(self.level.read(), false, TimeUs(at));
            let page = self.screen.page("");
            self.feed
                .update(&self.screen, page, TimeUs(at))
                .events
                .panels
        }
    }

    fn key(control: ControlId, value: i32) -> (DeviceId, ControlId, i32) {
        (KEYBOARD, control, value)
    }

    #[test]
    fn a_fresh_back_reaches_the_waiting_decision_screen() {
        let mut r = Rig::new();
        r.controls.close_epoch();
        r.wake();
        r.batch(&[(PAD, ControlId(2), 1), (PAD, ControlId(2), 0)], false);
        let deadline = TimeUs(r.now + 1);
        r.batch(&[(PAD, ControlId(2), 1), (PAD, ControlId(2), 0)], false);
        let (_tap, empty) = input::menu_queue(input::MenuBindings {
            product: PRODUCT,
            controls: Vec::new(),
            step: 1,
            relative: None,
            wrap: None,
        });
        let mut pad = crate::result_input::Pad {
            receiver: Some(std::mem::replace(&mut r.menu, empty)),
            dropped: 0,
        };
        let stale = pad.pop_stamped();
        assert!(
            stale.is_some_and(|(e, _, _, at)| e.is_black() && at.0 < deadline.0),
            "the Back before T was observed: {stale:?}"
        );
        assert!(
            crate::selection::take_presses(&r.controls, None, &mut pad, deadline)
                .cancel
                .is_some(),
            "the fresh Back was lost"
        );
    }

    #[test]
    fn a_panel_held_through_the_epoch_is_masked_before_the_fence_answer() {
        let mut r = Rig::new();
        r.controls.close_epoch();
        r.wake();
        r.batch(&[key(E, 1)], false);
        assert!(!r.level.read().start, "closed in the epoch");
        r.controls.open_epoch();
        let before = r.level.read().generation;
        r.link.request_fence(1);
        r.wake();
        assert_eq!(
            r.level.read().generation,
            before,
            "a level with the held START was published"
        );
        assert!(!r.level.read().start);
        r.batch(&[key(E, 0)], false);
        r.batch(&[key(E, 1)], false);
        assert!(r.level.read().start);
    }

    #[test]
    fn panels_follow_start_and_select_and_no_lost_release_keeps_one() {
        let mut r = Rig::new();
        let t = |ms: i64| Some(TimeUs(ms * 1_000));
        assert_eq!(r.look(5_000), [None; 3]);
        std::thread::park_timeout(std::time::Duration::ZERO);
        r.batch(&[key(E, 1)], false);
        let began = std::time::Instant::now();
        std::thread::park_timeout(std::time::Duration::from_secs(60));
        assert!(
            began.elapsed() < std::time::Duration::from_secs(30),
            "the game thread was not woken"
        );
        assert_eq!(r.look(10_000), [t(10), None, None]);
        assert_eq!(r.look(11_000), [t(10), None, None], "still open");
        r.batch(&[key(W, 1)], false);
        assert_eq!(r.look(20_000), [None, None, t(20)]);
        r.batch(&[key(E, 0)], false);
        assert_eq!(r.look(30_000), [None, t(30), None]);
        r.batch(&[key(W, 0)], false);
        assert_eq!(r.look(40_000), [None; 3]);
        r.batch(&[key(E, 1)], false);
        assert_eq!(r.look(41_000), [t(41), None, None]);
        r.batch(&[key(E, 0)], false);
        r.batch(&[key(E, 1)], false);
        assert_eq!(r.look(42_000), [t(42), None, None]);
        r.feed.enter(TimeUs(43_000));
        assert_eq!(r.look(43_000), [t(43), None, None]);
        r.batch(&[key(E, 0)], false);
        assert_eq!(r.look(44_000), [None; 3]);

        r.batch(&[key(E, 1)], false);
        let mut presses = Vec::new();
        for _ in 0..=input::MENU_QUEUE {
            presses.extend([(PAD, ControlId(1), 1), (PAD, ControlId(1), 0)]);
        }
        r.batch(&presses, false);
        assert!(r.menu.dropped() > 0, "overflowed");
        assert_eq!(r.menu.pop_panel(), Some((MenuEvent::Key(1), Some(0))));
        assert_eq!(r.look(50_000), [t(50), None, None]);
        r.batch(&[key(E, 0)], false);
        assert_eq!(r.look(60_000), [None; 3]);

        r.batch(&[key(E, 1)], false);
        assert_eq!(r.look(70_000), [t(70), None, None]);
        r.controls.focus(false);
        r.wake();
        assert_eq!(r.look(80_000), [None; 3]);
        r.batch(&[key(E, 0)], true);
        r.controls.focus(true);
        r.wake();
        assert_eq!(r.look(90_000), [None; 3]);
        r.batch(&[key(E, 1)], false);
        r.controls.focus(false);
        r.wake();
        assert_eq!(r.look(100_000), [None; 3]);
        r.controls.focus(true);
        r.wake();
        assert_eq!(r.look(110_000), [t(110), None, None]);
        r.controls.focus(false);
        r.controls.focus(true);
        r.wake();
        assert_eq!(r.look(115_000), [t(115), None, None]);

        r.sources.begin_batch(TimeUs(r.now + 500));
        r.sources.disconnect(KEYBOARD);
        r.sources.end_batch(TimeUs(r.now + 500));
        r.wake();
        assert_eq!(r.look(120_000), [None; 3]);
        r.sources.begin_batch(TimeUs(r.now + 500));
        r.sources.connect(KEYBOARD, DeviceKind::Keyboard);
        r.sources.end_batch(TimeUs(r.now + 500));

        r.batch(&[key(E, 1)], false);
        assert_eq!(r.look(130_000), [t(130), None, None]);
        r.open();
        assert_eq!(r.look(140_000), [None; 3]);
        r.batch(&[key(E, 0)], false);
        r.close();
        r.link.requests.send(Request::Idle).unwrap();
        r.wake();
        r.feed.enter(TimeUs(150_000));
        assert_eq!(r.look(150_000), [None; 3]);

        r.batch(&[key(E, 1)], false);
        assert_eq!(r.look(160_000), [t(160), None, None]);
        r.open();
        r.close();
        r.link.requests.send(Request::Idle).unwrap();
        r.wake();
        r.feed.enter(TimeUs(170_000));
        assert_eq!(r.look(170_000), [t(170), None, None]);
    }

    impl Rig {
        fn open(&mut self) {
            self.link
                .requests
                .send(Request::Open {
                    lead_in: LEAD_IN,
                    logic: std::thread::current(),
                    recorded: recorded(),
                    gate: None,
                    focus: None,
                })
                .unwrap();
            self.wake();
            assert!(matches!(
                self.link.replies.try_recv(),
                Ok(Reply::Opened(..))
            ));
        }

        fn close(&mut self) {
            self.link.requests.send(Request::Close).unwrap();
            self.wake();
            assert!(matches!(
                self.link.replies.try_recv(),
                Ok(Reply::Closed(..))
            ));
        }
    }
}

#[cfg(test)]
mod replay_tests {
    use std::sync::Arc;

    use bms_model::TimeUs;
    use eval::{ControlId, InputKind, PhysicalInputEvent, SourceId};
    use input::hid::HidProduct;
    use input::{
        AdjustmentBindings, DeviceId, DeviceKind, Packet, PadMeaning, QpcClock, REPLAY_DEVICES,
        SourceSet, TapControl, Waker, adjustment_queue,
    };

    use super::autoplay_tests::{LEAD_IN, recorded, set};
    use super::{Hook, InputLink, Mode, ReplayFeed, Reply, Request, link};
    use crate::controls::Controls;

    const MS: i64 = 1_000;
    const Z: ControlId = ControlId(0x2c);
    const S: ControlId = ControlId(0x1f);
    const KEYBOARD: DeviceId = DeviceId(1);
    const REPLAYED: DeviceId = DeviceId(REPLAY_DEVICES);

    fn record() -> replay::PlayRecord {
        let profile = game::DeviceSettings::default().profile(&[DeviceKind::Keyboard], &[]);
        let events = [(500, 1), (550, 0)]
            .map(|(ms, value)| PhysicalInputEvent {
                received: TimeUs(ms * MS),
                source: SourceId(0),
                kind: InputKind::Control { control: Z, value },
            })
            .to_vec();
        replay::PlayRecord {
            assist: Default::default(),
            ln_mode: bms_model::LnMode::Ln,
            start_tuning: None,
            versions: replay::Versions {
                evaluator: rules::Implementation::STANDARD_VERSION,
                app: "0.0.0-test".to_owned(),
                provenance: replay::BuildProvenance::Development,
            },
            chart: replay::ChartRecord::default(),
            preset: replay::PresetRecord::of(&rules::tapestry()),
            session_policy: "default".to_owned(),
            devices: replay::DeviceRecord {
                sources: vec![replay::SourceRecord {
                    kind: replay::DeviceKind::Keyboard,
                    receive: replay::ReceiveMethod::RawInput,
                    profile: profile.sources[0].clone(),
                    axis_out_of_range: 0,
                }],
                audio_offset: TimeUs(0),
                display_offset: TimeUs(0),
                wake: replay::WakePolicy::Timer {
                    heartbeat_us: 1_000,
                },
            },
            play_type: replay::PlayType::Full,
            speed: bms_model::Speed::NORMAL,
            start: eval::InputStart {
                opened_at: TimeUs(-LEAD_IN.0),
                held: vec![(SourceId(0), S, 1)],
            },
            events,
            arrivals: Vec::new(),
            status: replay::Status {
                end: replay::EndStatus::PlayedToEnd,
                finalized: TimeUs(1_000 * MS),
                incomplete: replay::Incomplete::default(),
            },
        }
    }

    fn hooked() -> (SourceSet, Arc<Controls>, Hook, InputLink) {
        let mut sources = set();
        sources.begin_batch(TimeUs(0));
        sources.connect(KEYBOARD, DeviceKind::Keyboard);
        sources.end_batch(TimeUs(0));
        let controls = Arc::new(Controls::new(QpcClock::start()));
        controls.set_latch(sources.gate().handle());
        controls.focus(true);
        let (hook, link) = link(Arc::clone(&controls), Mode::Clock, Waker::new().unwrap());
        (sources, controls, hook, link)
    }

    fn open(
        hook: &mut Hook,
        link: &InputLink,
        sources: &mut SourceSet,
        at: i64,
    ) -> game::Opening<input::SourceReader> {
        link.requests
            .send(Request::Open {
                lead_in: LEAD_IN,
                logic: std::thread::current(),
                recorded: recorded(),
                gate: None,
                focus: None,
            })
            .unwrap();
        hook.wake(sources, TimeUs(at));
        match link.replies.try_recv().unwrap() {
            Reply::Opened(o, _) => o,
            Reply::Closed(..) | Reply::Deferred => panic!("an open is answered by an opening"),
        }
    }

    fn raw_press(sources: &mut SourceSet, at: i64) {
        sources.begin_batch(TimeUs(at));
        sources.packet(&Packet {
            device: KEYBOARD,
            control: Z,
            value: 1,
            background: false,
        });
        sources.end_batch(TimeUs(at));
    }

    #[test]
    fn a_playback_feeds_the_record_on_the_clock_in_place_of_the_devices() {
        let (mut sources, _controls, mut hook, link) = hooked();
        let queue = sources.queue_capacity();
        link.replay(Some(ReplayFeed::of(&record())));
        for play in 0..2_i64 {
            let t = 10_000 * MS + play * 10_000 * MS;
            let origin = t + LEAD_IN.0;
            let mut opening = open(&mut hook, &link, &mut sources, t);
            assert_eq!(opening.kinds, [DeviceKind::Keyboard], "play {play}");
            let participants: Vec<_> = sources.participants().map(|(d, _)| d).collect();
            assert_eq!(participants, [REPLAYED], "play {play}");
            assert_eq!(opening.start.held, [(SourceId(0), S, 1)], "play {play}");
            assert_eq!(opening.start.opened_at, TimeUs(-LEAD_IN.0));

            raw_press(&mut sources, origin + 600 * MS);
            let reader = &mut opening.readers[0];
            assert!(reader.is_empty());
            assert!(
                reader.published().received_up_to < TimeUs(500 * MS),
                "play {play}"
            );
            hook.wake(&mut sources, TimeUs(origin + 520 * MS));
            assert_eq!(reader.published().received_up_to, TimeUs(520 * MS - 1));
            hook.wake(&mut sources, TimeUs(origin + 600 * MS));
            assert_eq!(reader.published().received_up_to, TimeUs(600 * MS - 1));
            let mut got = Vec::new();
            while let Some(e) = reader.pop() {
                got.push((e.received, e.kind));
            }
            assert_eq!(
                got,
                [500, 550].map(|ms| (
                    TimeUs(ms * MS),
                    InputKind::Control {
                        control: Z,
                        value: i32::from(ms == 500)
                    }
                )),
                "play {play}"
            );
            link.requests.send(Request::Close).unwrap();
            hook.wake(&mut sources, TimeUs(origin + 2_000 * MS));
            assert!(matches!(link.replies.try_recv(), Ok(Reply::Closed(..))));
            assert_eq!(sources.takes_part(KEYBOARD), Some(true));
            assert_eq!(sources.takes_part(REPLAYED), None);
        }
        link.replay(None);
        let opening = open(&mut hook, &link, &mut sources, 40_000 * MS);
        let participants: Vec<_> = sources.participants().map(|(d, _)| d).collect();
        assert_eq!(participants, [KEYBOARD]);
        assert_eq!(
            opening.start.held,
            [(SourceId(0), Z, 1)],
            "its own Z, still held"
        );
        assert_eq!(sources.queue_capacity(), queue);
    }

    #[test]
    fn a_playback_opens_its_sources_with_the_device_table_full() {
        let (mut sources, _controls, mut hook, link) = hooked();
        sources.begin_batch(TimeUs(MS));
        for d in 2..=4 {
            sources.connect(DeviceId(d), DeviceKind::Keyboard);
        }
        sources.end_batch(TimeUs(MS));
        sources.begin_batch(TimeUs(2 * MS));
        sources.connect(DeviceId(5), DeviceKind::Keyboard);
        sources.end_batch(TimeUs(2 * MS));
        assert_eq!(sources.takes_part(DeviceId(5)), None, "the table is full");
        link.replay(Some(ReplayFeed::of(&record())));
        let opening = open(&mut hook, &link, &mut sources, 10_000 * MS);
        assert_eq!(opening.kinds, [DeviceKind::Keyboard]);
        let participants: Vec<_> = sources.participants().map(|(d, _)| d).collect();
        assert_eq!(participants, [REPLAYED]);
        assert_eq!(opening.start.held, [(SourceId(0), S, 1)]);
    }

    #[test]
    fn a_played_back_key_bound_to_start_now_reaches_no_adjustment() {
        let mut device = game::DeviceSettings::default();
        device.keyboard.lanes.retain(|l| l.control != Z.0);
        device.keyboard.start = Some(Z.0);
        let keys = game::KeyConfigs::from(&device);
        let plan = game::AdjustmentConfig::default()
            .plan(&keys, None, None)
            .unwrap();
        let options =
            game::PlayOptions::new(game::HiSpeedSettings::default(), game::Covers::default())
                .unwrap();
        let (_driver, tap, _reader) = game::AdjustDriver::new(&plan, options, 0).unwrap();
        let (mut sources, _controls, mut hook, link) = hooked();
        sources.set_adjustment(tap);
        link.replay(Some(ReplayFeed::of(&record())));
        let t = 10_000 * MS;
        let _opening = open(&mut hook, &link, &mut sources, t);
        hook.wake(&mut sources, TimeUs(t + LEAD_IN.0 + 520 * MS));
        assert!(!sources.holding());
    }

    const PAD: DeviceId = DeviceId(2);
    const NEW_PAD: DeviceId = DeviceId(3);
    const PRODUCT: HidProduct = HidProduct {
        vendor_id: 0x1A2B,
        product_id: 0x3C4D,
        interface: None,
    };
    const BUTTON_START: ControlId = ControlId(0x0009_0009);
    const BUTTON_SELECT: ControlId = ControlId(0x0009_000A);

    fn pad_tap(sources: &mut SourceSet, controls: &Controls, hook: &mut Hook, link: &InputLink) {
        controls.quit_leaves();
        controls.set_quit_hold(300 * MS);
        let pad = |control| TapControl::Controller {
            product: PRODUCT,
            control,
        };
        let (mut tap, _rx) = adjustment_queue(AdjustmentBindings {
            controls: vec![(pad(BUTTON_START), 0), (pad(BUTTON_SELECT), 1)],
            latched: 0b11,
            ..AdjustmentBindings::default()
        })
        .unwrap();
        tap.set_active(true);
        tap.set_panel_roles(0b01, 0b10);
        link.tap(tap);
        hook.wake(sources, TimeUs(1));
        controls.enter_pad(PadMeaning::Play);
    }

    fn plug(hook: &mut Hook, sources: &mut SourceSet, device: DeviceId, at: i64) {
        sources.begin_batch(TimeUs(at));
        sources.connect(device, DeviceKind::Controller);
        sources.set_product(device, PRODUCT);
        sources.end_batch(TimeUs(at));
        hook.wake(sources, TimeUs(at));
    }

    fn unplug(hook: &mut Hook, sources: &mut SourceSet, device: DeviceId, at: i64) {
        sources.begin_batch(TimeUs(at));
        sources.disconnect(device);
        sources.end_batch(TimeUs(at));
        hook.wake(sources, TimeUs(at));
    }

    fn batch(hook: &mut Hook, sources: &mut SourceSet, at: i64, packets: &[(DeviceId, ControlId)]) {
        sources.begin_batch(TimeUs(at));
        for &(device, control) in packets {
            sources.packet(&Packet {
                device,
                control,
                value: 1,
                background: false,
            });
        }
        sources.end_batch(TimeUs(at));
        hook.wake(sources, TimeUs(at + 1));
    }

    fn hold_to_quit(
        hook: &mut Hook,
        sources: &mut SourceSet,
        controls: &Controls,
        pad: DeviceId,
        at: i64,
    ) {
        batch(hook, sources, at, &[(pad, BUTTON_START)]);
        batch(
            hook,
            sources,
            at + 10 * MS,
            &[(pad, BUTTON_SELECT), (KEYBOARD, Z)],
        );
        hook.wake(sources, TimeUs(at + 10 * MS + 2));
        assert_eq!(controls.take(), None);
        hook.wake(sources, TimeUs(at + 310 * MS));
        assert_eq!(controls.take(), Some(game::Command::Quit));
    }

    fn fed(opening: &mut game::Opening<input::SourceReader>) -> Vec<PhysicalInputEvent> {
        let [reader] = opening.readers.as_mut_slice() else {
            panic!("{} sources", opening.readers.len());
        };
        std::iter::from_fn(|| reader.pop()).collect()
    }

    fn ask(
        hook: &mut Hook,
        link: &InputLink,
        sources: &mut SourceSet,
        at: i64,
        (gate, focus): (Option<u32>, Option<u64>),
    ) -> Reply {
        link.requests
            .send(Request::Open {
                lead_in: LEAD_IN,
                logic: std::thread::current(),
                recorded: recorded(),
                gate,
                focus,
            })
            .unwrap();
        hook.wake(sources, TimeUs(at));
        link.replies.try_recv().unwrap()
    }

    fn close(hook: &mut Hook, link: &InputLink, sources: &mut SourceSet, at: i64) {
        link.requests.send(Request::Close).unwrap();
        hook.wake(sources, TimeUs(at));
        assert!(matches!(link.replies.try_recv(), Ok(Reply::Closed(..))));
    }

    fn sources_of(sources: &SourceSet) -> Vec<DeviceId> {
        sources.participants().map(|(d, _)| d).collect()
    }

    #[test]
    fn the_watching_controller_quits_a_playback_and_feeds_nothing() {
        let (mut sources, controls, mut hook, link) = hooked();
        pad_tap(&mut sources, &controls, &mut hook, &link);
        plug(&mut hook, &mut sources, PAD, MS);
        let record = record();
        link.replay(Some(ReplayFeed::of(&record)));
        let t = 10_000 * MS;
        let origin = t + LEAD_IN.0;
        let mut opening = open(&mut hook, &link, &mut sources, t);
        hold_to_quit(&mut hook, &mut sources, &controls, PAD, origin + 100 * MS);
        hook.wake(&mut sources, TimeUs(origin + 2_000 * MS));
        assert_eq!(opening.start, record.start);
        assert_eq!(fed(&mut opening), record.events);
        close(&mut hook, &link, &mut sources, origin + 3_000 * MS);
        assert!(
            link.connected(),
            "the record's sources ending is no removal"
        );
        unplug(&mut hook, &mut sources, PAD, origin + 3_100 * MS);
        assert!(link.connected(), "the keyboard is still there");
        unplug(&mut hook, &mut sources, KEYBOARD, origin + 3_200 * MS);
        assert!(!link.connected(), "the player's last device was removed");
    }

    #[test]
    fn a_device_first_connected_while_a_playback_is_deferred_only_watches() {
        let (mut sources, controls, mut hook, link) = hooked();
        pad_tap(&mut sources, &controls, &mut hook, &link);
        let record = record();
        link.replay(Some(ReplayFeed::of(&record)));
        let t = 10_000 * MS;
        let deferred = ask(&mut hook, &link, &mut sources, t, (Some(1), Some(99)));
        assert!(matches!(deferred, Reply::Deferred));
        plug(&mut hook, &mut sources, PAD, t + 10 * MS);
        let reopen = t + 20 * MS;
        let Reply::Opened(mut opening, _) =
            ask(&mut hook, &link, &mut sources, reopen, (Some(2), None))
        else {
            panic!("the opening asked again did not open");
        };
        assert_eq!(sources_of(&sources), [REPLAYED]);
        assert_eq!(opening.kinds, [DeviceKind::Keyboard]);
        let origin = reopen + LEAD_IN.0;
        hold_to_quit(&mut hook, &mut sources, &controls, PAD, origin + 100 * MS);
        hook.wake(&mut sources, TimeUs(origin + 2_000 * MS));
        assert_eq!(fed(&mut opening), record.events);
    }

    #[test]
    fn a_device_plugged_in_during_a_playback_watches() {
        let (mut sources, controls, mut hook, link) = hooked();
        pad_tap(&mut sources, &controls, &mut hook, &link);
        let record = record();
        link.replay(Some(ReplayFeed::of(&record)));
        let t = 10_000 * MS;
        let origin = t + LEAD_IN.0;
        let mut opening = open(&mut hook, &link, &mut sources, t);
        plug(&mut hook, &mut sources, PAD, origin + 50 * MS);
        hold_to_quit(&mut hook, &mut sources, &controls, PAD, origin + 100 * MS);
        hook.wake(&mut sources, TimeUs(origin + 2_000 * MS));
        assert_eq!(sources_of(&sources), [REPLAYED]);
        assert_eq!(fed(&mut opening), record.events);
    }

    #[test]
    fn a_playback_s_tail_follows_the_devices_connected_now() {
        let (mut sources, _controls, mut hook, link) = hooked();
        link.replay(Some(ReplayFeed::of(&record())));
        let t = 10_000 * MS;
        let origin = t + LEAD_IN.0;
        let _opening = open(&mut hook, &link, &mut sources, t);
        hook.wake(&mut sources, TimeUs(origin + 2_000 * MS));
        close(&mut hook, &link, &mut sources, origin + 3_000 * MS);
        assert!(link.connected());
        plug(&mut hook, &mut sources, NEW_PAD, origin + 3_100 * MS);
        unplug(&mut hook, &mut sources, KEYBOARD, origin + 3_200 * MS);
        assert!(link.connected(), "a device plugged in since is connected");
        unplug(&mut hook, &mut sources, NEW_PAD, origin + 3_300 * MS);
        assert!(!link.connected(), "no device is connected");
    }

    fn two_source_record() -> replay::PlayRecord {
        let mut record = record();
        let second = record.devices.sources[0].clone();
        record.devices.sources.push(second);
        record
    }

    fn defer_a_playback(hook: &mut Hook, link: &InputLink, sources: &mut SourceSet, at: i64) {
        let deferred = ask(hook, link, sources, at, (Some(1), Some(99)));
        assert!(matches!(deferred, Reply::Deferred));
        assert_eq!(sources.takes_part(REPLAYED), None, "a fed device left");
    }

    #[test]
    fn a_deferred_playback_left_for_a_normal_play_leaves_no_fed_source() {
        let (mut sources, _controls, mut hook, link) = hooked();
        link.replay(Some(ReplayFeed::of(&two_source_record())));
        let t = 10_000 * MS;
        defer_a_playback(&mut hook, &link, &mut sources, t);
        link.replay(None);
        let opening = open(&mut hook, &link, &mut sources, t + 100 * MS);
        assert_eq!(sources_of(&sources), [KEYBOARD]);
        assert_eq!(opening.readers.len(), 1);
    }

    #[test]
    fn a_deferred_playback_left_for_a_smaller_one_leaves_no_old_fed_source() {
        let (mut sources, _controls, mut hook, link) = hooked();
        link.replay(Some(ReplayFeed::of(&two_source_record())));
        let t = 10_000 * MS;
        defer_a_playback(&mut hook, &link, &mut sources, t);
        link.replay(Some(ReplayFeed::of(&record())));
        let opening = open(&mut hook, &link, &mut sources, t + 100 * MS);
        assert_eq!(sources_of(&sources), [REPLAYED]);
        assert_eq!(opening.kinds, [DeviceKind::Keyboard]);
    }

    #[test]
    fn a_new_replay_ends_the_playback_left_open() {
        let (mut sources, _controls, mut hook, link) = hooked();
        link.replay(Some(ReplayFeed::of(&record())));
        let _opening = open(&mut hook, &link, &mut sources, 10_000 * MS);
        assert_eq!(sources.takes_part(REPLAYED), Some(true));
        link.replay(None);
        hook.wake(&mut sources, TimeUs(10_100 * MS));
        assert_eq!(sources.takes_part(REPLAYED), None);
        assert_eq!(sources.takes_part(KEYBOARD), Some(true));
    }
}
