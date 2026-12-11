use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

use skin_model::media::{
    Fault, Frame, Geometry, Reader, SLOT_HEADER_WORDS, SLOTS, Slot, WATERMARK_WORD, Window, Words,
    Writer,
};

const FREE: u64 = 0;
const WRITING: u64 = 1;
const READY: u64 = 2;

const SEQ: usize = 1;
const RUN: usize = 2;
const STAMP: usize = 3;

fn geometry() -> Geometry {
    let g = Geometry::new(4, 2).unwrap();
    assert_eq!((g.frame_bytes(), g.frame_words()), (12, 2));
    g
}

fn frame(seq: u64) -> Vec<u8> {
    (0..12_u64).map(|i| (seq * 37 + i * 11 + 1) as u8).collect()
}

fn state_word(g: Geometry, slot: usize) -> usize {
    g.frame_start(slot) - SLOT_HEADER_WORDS
}

fn slot_word(ring: &[AtomicU64], g: Geometry, slot: usize, i: usize) -> u64 {
    ring[state_word(g, slot) + i].load(Ordering::Relaxed)
}

fn ready(ring: &[AtomicU64], g: Geometry) -> Vec<(u64, u64, i64, usize)> {
    (0..SLOTS)
        .filter(|&s| slot_word(ring, g, s, 0) == READY)
        .map(|s| {
            (
                slot_word(ring, g, s, SEQ),
                slot_word(ring, g, s, RUN),
                slot_word(ring, g, s, STAMP).cast_signed(),
                s,
            )
        })
        .collect()
}

pub struct RunPlan {
    window: Window,
    stamps: &'static [i64],
}

#[derive(Clone, Copy, Debug)]
pub enum Game {
    Poll(i64),
    Start,
}

pub struct Plan {
    runs: &'static [RunPlan],
    script: &'static [Game],
    breach: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Proceed,
    Take,
    Claim(usize),
    ClaimLate(usize),
    Publish,
    Raise,
}

struct ClaimView<'a> {
    ring: &'a [AtomicU64],
    g: Geometry,
    target: usize,
    busy: AtomicU64,
}

impl Words for ClaimView<'_> {
    fn words(&self, start: usize, len: usize) -> Option<&[AtomicU64]> {
        let other =
            len == 1 && (0..SLOTS).any(|s| s != self.target && start == state_word(self.g, s));
        if other {
            return Some(std::slice::from_ref(&self.busy));
        }
        self.ring.words(start, len)
    }
}

struct PublishView<'a> {
    ring: &'a [AtomicU64],
    shadow: &'a AtomicU64,
    log: RefCell<Vec<(usize, usize)>>,
}

impl Words for PublishView<'_> {
    fn words(&self, start: usize, len: usize) -> Option<&[AtomicU64]> {
        self.log.borrow_mut().push((start, len));
        if (start, len) == (WATERMARK_WORD, 1) {
            return Some(std::slice::from_ref(self.shadow));
        }
        self.ring.words(start, len)
    }
}

struct WorkerModel {
    writer: Writer,
    shadow: AtomicU64,
    run: usize,
    next: usize,
    seq: u64,
    claimed: Option<(Slot, u64, i64)>,
    raise: bool,
    taken: usize,
    late: Option<(u64, i64)>,
    published: Vec<(u64, u64, i64)>,
}

impl WorkerModel {
    fn attach(ring: &[AtomicU64]) -> Self {
        Self {
            writer: Writer::attach(ring).unwrap(),
            shadow: AtomicU64::new(0),
            run: 0,
            next: 0,
            seq: 0,
            claimed: None,
            raise: false,
            taken: 0,
            late: None,
            published: Vec::new(),
        }
    }

    fn fingerprint(&self, h: &mut impl Hasher) {
        (
            self.run,
            self.next,
            self.seq,
            self.claimed.as_ref().map(|(s, r, t)| (s.index(), *r, *t)),
            self.raise,
            self.taken,
            self.late,
            self.shadow.load(Ordering::Relaxed),
        )
            .hash(h);
    }

    fn has_frames(&self, plan: &Plan) -> bool {
        self.next < plan.runs[self.run].stamps.len()
    }

    fn options(&self, sent: usize, ring: &[AtomicU64], g: Geometry, plan: &Plan) -> Vec<Step> {
        let mut steps = vec![Step::Proceed];
        if self.raise {
            steps.push(Step::Raise);
            return steps;
        }
        if self.claimed.is_some() {
            steps.push(Step::Publish);
            return steps;
        }
        if self.taken < sent {
            steps.push(Step::Take);
        }
        let free = (0..SLOTS).filter(|&s| slot_word(ring, g, s, 0) == FREE);
        if self.has_frames(plan) {
            steps.extend(free.clone().map(Step::Claim));
        }
        if self.late.is_some() {
            steps.extend(free.map(Step::ClaimLate));
        }
        steps
    }

    fn apply(
        &mut self,
        step: Step,
        ring: &[AtomicU64],
        g: Geometry,
        plan: &Plan,
        loaded: usize,
    ) -> bool {
        match step {
            Step::Proceed => unreachable!("not a worker's step"),
            Step::Take => {
                let (earlier, next) = (self.run, self.next);
                self.taken += 1;
                self.run = self.taken;
                self.next = 0;
                if plan.breach && self.late.is_none() && next < plan.runs[earlier].stamps.len() {
                    self.late = Some((earlier as u64 + 1, plan.runs[earlier].stamps[next]));
                }
            }
            Step::Claim(target) => {
                let slot = self.claim(ring, g, target);
                let stamp = plan.runs[self.run].stamps[self.next];
                self.next += 1;
                self.claimed = Some((slot, self.run as u64 + 1, stamp));
            }
            Step::ClaimLate(target) => {
                let slot = self.claim(ring, g, target);
                let (run, stamp) = self.late.take().unwrap();
                self.claimed = Some((slot, run, stamp));
            }
            Step::Publish => {
                let (slot, run, stamp) = self.claimed.take().unwrap();
                let index = slot.index();
                let seq = self.seq + 1;
                let view = PublishView {
                    ring,
                    shadow: &self.shadow,
                    log: RefCell::new(Vec::new()),
                };
                self.writer
                    .publish(
                        &view,
                        slot,
                        &frame(seq),
                        seq,
                        run,
                        skin_model::media::Stamp {
                            at: stamp,
                            duration: 33_333,
                        },
                        skin_model::media::ChromaLocation::Left,
                    )
                    .unwrap();
                assert_publication_order(&view.log.borrow(), g, index);
                self.seq = seq;
                self.raise = true;
                self.published.push((seq, run, stamp));
                return index < loaded;
            }
            Step::Raise => {
                ring[WATERMARK_WORD]
                    .fetch_max(self.shadow.load(Ordering::Relaxed), Ordering::Release);
                self.raise = false;
            }
        }
        false
    }

    fn claim(&self, ring: &[AtomicU64], g: Geometry, target: usize) -> Slot {
        let view = ClaimView {
            ring,
            g,
            target,
            busy: AtomicU64::new(WRITING),
        };
        let slot = self.writer.claim(&view).expect("the free slot");
        assert_eq!(slot.index(), target);
        assert_eq!(slot_word(ring, g, target, 0), WRITING, "claimed");
        slot
    }

    fn finished(&self, sent: usize, plan: &Plan) -> bool {
        self.taken == sent
            && !self.has_frames(plan)
            && self.claimed.is_none()
            && !self.raise
            && self.late.is_none()
    }
}

#[track_caller]
fn assert_publication_order(log: &[(usize, usize)], g: Geometry, slot: usize) {
    let state = state_word(g, slot);
    let n = log.len();
    assert!(n >= 3, "a publication of {n} requests: {log:?}");
    assert_eq!(
        log[n - 1],
        (WATERMARK_WORD, 1),
        "the watermark rises last: {log:?}"
    );
    assert_eq!(
        log[n - 2],
        (state, 1),
        "the slot is marked ready before it: {log:?}"
    );
    let frame = g.frame_start(slot)..g.frame_start(slot) + g.frame_words();
    for &(start, len) in &log[..n - 2] {
        let field = len == 1 && start > state && start < frame.start;
        let in_frame = frame.contains(&start) && start + len <= frame.end;
        assert!(
            field || in_frame,
            "the worker asked for {start}+{len} before it marked slot {slot} ready: {log:?}"
        );
    }
}

#[derive(Clone, Copy, Debug, Default, Hash)]
struct Shown(Option<(u64, i64, u64)>);

#[derive(Debug, Default)]
pub struct Reached {
    pub runs: u64,
    pub states: usize,
    pub polls: u64,
    pub passed: u64,
    pub deferred: u64,
    pub unread: u64,
    pub blocked: u64,
    pub staged: u64,
}

struct Exec<'a> {
    plan: &'a Plan,
    g: Geometry,
    ring: &'a [AtomicU64],
    worker: RefCell<WorkerModel>,
    sent: Cell<usize>,
    prefix: &'a [(usize, usize)],
    made: RefCell<Vec<(usize, usize)>>,
    visited: &'a RefCell<HashSet<u64>>,
    reached: &'a RefCell<Reached>,
    pruned: Cell<bool>,
    draining: Cell<bool>,
    poll_key: Cell<u64>,
    trace: RefCell<Vec<u64>>,
    loaded: Cell<usize>,
    watermark: Cell<Option<u64>>,
    below: RefCell<Vec<(u64, u64, i64, usize)>>,
    debug: RefCell<String>,
}

struct ReaderView<'e, 'a>(&'e Exec<'a>);

impl Words for ReaderView<'_, '_> {
    fn words(&self, start: usize, len: usize) -> Option<&[AtomicU64]> {
        let e = self.0;
        let watermark = (start, len) == (WATERMARK_WORD, 1);
        let scan = e.loaded.get();
        let state = len == 1 && scan < SLOTS && start == state_word(e.g, scan);
        if watermark || state {
            e.schedule(start, len);
        }
        if state {
            e.loaded.set(scan + 1);
        }
        if watermark {
            let w = e.ring[WATERMARK_WORD].load(Ordering::Relaxed);
            e.watermark.set(Some(w));
            *e.below.borrow_mut() = ready(e.ring, e.g)
                .into_iter()
                .filter(|f| f.0 <= w)
                .collect();
        }
        let words = e.ring.words(start, len);
        let mut trace = e.trace.borrow_mut();
        trace.extend([start as u64, len as u64]);
        trace.extend(
            words
                .into_iter()
                .flatten()
                .map(|w| w.load(Ordering::Relaxed)),
        );
        words
    }
}

impl Exec<'_> {
    fn schedule(&self, start: usize, len: usize) {
        loop {
            let steps = self
                .worker
                .borrow()
                .options(self.sent.get(), self.ring, self.g, self.plan);
            {
                let w = self.worker.borrow();
                if w.claimed.is_none()
                    && !w.raise
                    && w.has_frames(self.plan)
                    && steps.iter().all(|s| !matches!(s, Step::Claim(_)))
                {
                    self.reached.borrow_mut().blocked += 1;
                }
            }
            let step = self.choose(&steps, start, len);
            if step == Step::Proceed {
                return;
            }
            let passed = self.worker.borrow_mut().apply(
                step,
                self.ring,
                self.g,
                self.plan,
                self.loaded.get(),
            );
            if passed {
                self.reached.borrow_mut().passed += 1;
            }
        }
    }

    fn choose(&self, steps: &[Step], start: usize, len: usize) -> Step {
        if steps.len() == 1 || self.pruned.get() || self.draining.get() {
            return Step::Proceed;
        }
        let at = self.made.borrow().len();
        let index = if let Some(&(c, n)) = self.prefix.get(at) {
            assert_eq!(n, steps.len(), "the replay diverged at choice {at}");
            c
        } else {
            if !self.visited.borrow_mut().insert(self.key(start, len)) {
                self.pruned.set(true);
                return Step::Proceed;
            }
            0
        };
        self.made.borrow_mut().push((index, steps.len()));
        steps[index]
    }

    fn key(&self, start: usize, len: usize) -> u64 {
        let mut h = DefaultHasher::new();
        self.poll_key.get().hash(&mut h);
        self.trace.borrow().hash(&mut h);
        (start, len, self.loaded.get(), self.watermark.get()).hash(&mut h);
        self.below.borrow().hash(&mut h);
        self.ring[WATERMARK_WORD]
            .load(Ordering::Relaxed)
            .hash(&mut h);
        for s in 0..SLOTS {
            let state = slot_word(self.ring, self.g, s, 0);
            state.hash(&mut h);
            if state == READY {
                for w in &self.ring
                    [state_word(self.g, s) + 1..self.g.frame_start(s) + self.g.frame_words()]
                {
                    w.load(Ordering::Relaxed).hash(&mut h);
                }
            }
        }
        self.worker.borrow().fingerprint(&mut h);
        self.sent.get().hash(&mut h);
        h.finish()
    }

    fn poll(
        &self,
        reader: &mut Reader,
        shown: &mut Shown,
        at: usize,
        due: i64,
    ) -> Result<(), Fault> {
        let mut h = DefaultHasher::new();
        let mut debug = self.debug.borrow_mut();
        debug.clear();
        write!(debug, "{reader:?}").unwrap();
        (at, debug.as_str(), due, *shown).hash(&mut h);
        drop(debug);
        self.poll_key.set(h.finish());
        self.trace.borrow_mut().clear();
        self.loaded.set(0);
        self.watermark.set(None);
        self.below.borrow_mut().clear();
        let run = reader.run();
        let polled = read(reader, &ReaderView(self), due)?;

        let w = self.watermark.get().expect("the poll read the watermark");
        let below = self.below.borrow();
        let due_frames = below.iter().filter(|f| f.1 == run && f.2 <= due);
        let newest = due_frames.max_by_key(|f| f.0).map(|f| (f.0, f.2));
        assert_eq!(
            polled.taken.as_ref().map(|(f, _)| (f.seq, f.stamp)),
            newest,
            "the poll at {due} takes the newest frame of run {run} due and at or below the watermark {w}, of {below:?}"
        );
        let mut reached = self.reached.borrow_mut();
        reached.polls += 1;
        if let Some((f, bytes)) = &polled.taken {
            let f = *f;
            assert!(*bytes == frame(f.seq), "frame {} taken whole", f.seq);
            if let Some((seq, stamp, r)) = shown.0 {
                assert!(f.seq > seq, "{f:?} taken after frame {seq}");
                assert!(
                    r != run || f.stamp > stamp,
                    "{f:?} taken after stamp {stamp} in run {run}"
                );
            }
            shown.0 = Some((f.seq, f.stamp, run));
            reached.staged += 1;
        }
        let left = ready(self.ring, self.g);
        for p in self.worker.borrow().published.iter().filter(|p| p.0 > w) {
            assert!(
                left.iter().any(|l| l.0 == p.0),
                "frame {p:?} above the watermark {w} freed by the poll at {due} in run {run}"
            );
        }
        let mut freed = false;
        for f in below.iter() {
            if left.iter().any(|l| l.0 == f.0) {
                assert!(
                    f.1 == run && f.2 > due,
                    "frame {f:?} left behind by the poll at {due} in run {run}"
                );
            } else {
                freed = true;
                if f.1 < run {
                    reached.unread += 1;
                }
            }
        }
        assert_eq!(polled.freed, freed, "the poll says whether it freed slots");
        if left.iter().any(|l| l.0 > w) {
            reached.deferred += 1;
        }
        Ok(())
    }
}

struct Read {
    taken: Option<(Frame, Vec<u8>)>,
    freed: bool,
}

fn read<W: Words + ?Sized>(reader: &mut Reader, ring: &W, due: i64) -> Result<Read, Fault> {
    let peek = reader.peek(ring, due)?;
    let Some(d) = peek.due else {
        return Ok(Read {
            taken: None,
            freed: peek.freed,
        });
    };
    let g = reader.geometry();
    let w = g.width() as usize;
    let mut out = vec![0_u8; g.frame_bytes()];
    let mut written = vec![false; g.frame_bytes()];
    let mut sink = |at: usize, bytes: &[u8]| {
        let end = at + bytes.len();
        for w in &mut written[at..end] {
            assert!(!*w, "a byte written twice");
            *w = true;
        }
        out[at..end].copy_from_slice(bytes);
        true
    };
    let f = reader.take(ring, d, [w, w.div_ceil(2)], &mut sink)?;
    assert_eq!((f.seq, f.stamp), (d.seq(), d.stamp()));
    assert!(
        written.iter().all(|w| *w),
        "every byte of the frame written"
    );
    Ok(Read {
        taken: Some((f, out)),
        freed: true,
    })
}

enum Ended {
    Done(Vec<(usize, usize)>),
    Fault(Fault, Vec<(usize, usize)>),
}

fn execute(
    plan: &Plan,
    prefix: &[(usize, usize)],
    visited: &RefCell<HashSet<u64>>,
    reached: &RefCell<Reached>,
) -> Ended {
    let g = geometry();
    let mem: Vec<AtomicU64> = (0..g.words()).map(|_| AtomicU64::new(0)).collect();
    let ring = &*mem;
    let mut reader = Reader::new(ring, g, plan.runs[0].window).unwrap();
    let e = Exec {
        plan,
        g,
        ring,
        worker: RefCell::new(WorkerModel::attach(ring)),
        sent: Cell::new(0),
        prefix,
        made: RefCell::new(Vec::new()),
        visited,
        reached,
        pruned: Cell::new(false),
        draining: Cell::new(false),
        poll_key: Cell::new(0),
        trace: RefCell::new(Vec::new()),
        loaded: Cell::new(0),
        watermark: Cell::new(None),
        below: RefCell::new(Vec::new()),
        debug: RefCell::new(String::new()),
    };
    let mut shown = Shown::default();
    for (at, game) in plan.script.iter().enumerate() {
        match *game {
            Game::Start => {
                let next = e.sent.get() + 1;
                assert_eq!(reader.start_run(plan.runs[next].window), next as u64 + 1);
                e.sent.set(next);
            }
            Game::Poll(due) => {
                if let Err(f) = e.poll(&mut reader, &mut shown, at, due) {
                    return Ended::Fault(f, e.made.take());
                }
            }
        }
        if e.pruned.get() {
            return Ended::Done(e.made.take());
        }
    }

    e.draining.set(true);
    for _ in 0..64 {
        loop {
            let steps = e.worker.borrow().options(e.sent.get(), ring, g, plan);
            let Some(&step) = steps.iter().find(|s| **s != Step::Proceed) else {
                break;
            };
            e.worker.borrow_mut().apply(step, ring, g, plan, SLOTS);
        }
        if e.worker.borrow().finished(e.sent.get(), plan) && ready(ring, g).is_empty() {
            break;
        }
        if let Err(f) = e.poll(&mut reader, &mut shown, usize::MAX, i64::MAX) {
            return Ended::Fault(f, e.made.take());
        }
    }
    let worker = e.worker.borrow();
    assert!(
        worker.finished(e.sent.get(), plan) && ready(ring, g).is_empty(),
        "the ring did not drain: {:?}",
        ready(ring, g)
    );
    let last = worker
        .published
        .iter()
        .filter(|p| p.1 == reader.run())
        .max_by_key(|p| p.0)
        .map(|p| p.0);
    assert_eq!(
        shown.0.filter(|s| s.2 == reader.run()).map(|s| s.0),
        last,
        "the run's last frame shows once the ring drains"
    );
    drop(worker);
    Ended::Done(e.made.take())
}

pub fn explore(plan: &Plan) -> Result<Reached, (Fault, Vec<(usize, usize)>)> {
    let visited = RefCell::new(HashSet::new());
    let reached = RefCell::new(Reached::default());
    let mut prefix = Vec::new();
    loop {
        let mut made = match execute(plan, &prefix, &visited, &reached) {
            Ended::Fault(f, made) => return Err((f, made)),
            Ended::Done(made) => made,
        };
        reached.borrow_mut().runs += 1;
        loop {
            match made.pop() {
                None => {
                    let mut reached = reached.into_inner();
                    reached.states = visited.borrow().len();
                    return Ok(reached);
                }
                Some((c, n)) if c + 1 < n => {
                    made.push((c + 1, n));
                    break;
                }
                Some(_) => {}
            }
        }
        prefix = made;
    }
}

const fn open(first: i64) -> Window {
    Window {
        first,
        last: i64::MAX,
    }
}

static COOPERATING: Plan = Plan {
    runs: &[
        RunPlan {
            window: open(0),
            stamps: &[0, 100, 200],
        },
        RunPlan {
            window: open(50),
            stamps: &[50, 150],
        },
        RunPlan {
            window: open(300),
            stamps: &[300, 400],
        },
    ],
    script: &[
        Game::Poll(-1),
        Game::Poll(0),
        Game::Poll(150),
        Game::Start,
        Game::Poll(40),
        Game::Poll(100),
        Game::Start,
        Game::Poll(350),
    ],
    breach: false,
};

static BREACH: Plan = Plan {
    runs: &[
        RunPlan {
            window: open(0),
            stamps: &[0, 100, 200],
        },
        RunPlan {
            window: open(50),
            stamps: &[50, 150],
        },
    ],
    script: &[Game::Poll(0), Game::Start, Game::Poll(40), Game::Poll(100)],
    breach: true,
};

// Covers: T02
#[test]
fn ring_cooperating_writer_plays_in_order_in_every_interleaving() {
    let reached = explore(&COOPERATING).unwrap_or_else(|(f, choices)| {
        panic!("a cooperating worker failed its player: {f}; choices {choices:?}")
    });
    eprintln!("{reached:?}");
    assert!(
        reached.passed > 0
            && reached.deferred > 0
            && reached.unread > 0
            && reached.blocked > 0
            && reached.staged > 0,
        "the enumeration reaches every kind of interleaving: {reached:?}"
    );

    let (fault, choices) = explore(&BREACH).expect_err("a breach of the hand-over faults");
    assert!(
        matches!(fault, Fault::Sequence { .. }),
        "{fault} after choices {choices:?}"
    );
}
