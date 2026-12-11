use std::collections::VecDeque;

use bms_model::{Chart, TimeUs};
use eval::{
    EvalInput, Evaluator, GaugeState, InputKind, JudgeEvent, PhysicalInputEvent, Published,
    SourceId, SourceState, Staged, Tally, evaluation_time, merge, watermark,
};
use rules::RulePreset;

#[derive(Clone, Copy, Debug)]
pub enum Publish {
    Hold,
    LastPushed,
    Highest,
    Fraction(u16),
    Eval(TimeUs),
}

#[derive(Clone, Copy, Debug)]
pub struct SourceStep {
    pub push: usize,
    pub late_push: usize,
    pub publish: Publish,
    pub close: bool,
}

#[derive(Clone, Debug)]
pub struct Delivery {
    pub capacity: Vec<usize>,
    pub steps: Vec<Vec<SourceStep>>,
    pub staged_order: Vec<usize>,
    pub terminal: TimeUs,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub queue_full: usize,
    pub popped_beyond: usize,
    pub held_back: usize,
    pub late_pushed: usize,
    pub disconnects: usize,
    pub open_at_disconnect: usize,
    pub retirements: usize,
    pub inputs_at_w: usize,
}

#[derive(Clone, Debug)]
pub struct Live {
    pub events: Vec<JudgeEvent>,
    pub tally: Tally,
    pub gauges: Vec<GaugeState>,
    pub complete: bool,
    pub watermarks: Vec<TimeUs>,
    pub step_ends: Vec<usize>,
    pub stats: Stats,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Closure {
    None,
    Pending(TimeUs),
    OpenAt(TimeUs),
    Closed,
}

struct Producer {
    log: Vec<PhysicalInputEvent>,
    next: usize,
    queue: VecDeque<PhysicalInputEvent>,
    capacity: usize,
    publication: Published,
    closure: Closure,
    offset: TimeUs,
}

impl Producer {
    fn push(&mut self, k: usize, stats: &mut Stats) -> usize {
        let mut pushed = 0;
        while pushed < k && self.queue.len() < self.capacity && self.closure == Closure::None {
            let Some(&e) = self.log.get(self.next) else {
                break;
            };
            self.queue.push_back(e);
            self.next += 1;
            pushed += 1;
            if self.queue.len() == self.capacity {
                stats.queue_full += 1;
            }
            if e.kind == InputKind::Disconnected {
                stats.disconnects += 1;
                self.closure = Closure::Pending(e.received);
            }
        }
        pushed
    }

    fn highest(&self, terminal: TimeUs) -> i64 {
        let cap = terminal.0.saturating_add(self.offset.0);
        self.log
            .get(self.next)
            .map_or(cap, |e| cap.min(e.received.0.saturating_sub(1)))
    }

    fn publish(&mut self, choice: Publish, terminal: TimeUs) -> Result<(), String> {
        if self.closure != Closure::None {
            return Ok(());
        }
        let lo = self.publication.received_up_to.0;
        let hi = self.highest(terminal);
        if hi <= lo {
            return Ok(());
        }
        let target = match choice {
            Publish::Hold => return Ok(()),
            Publish::Highest => hi,
            Publish::LastPushed => match self.next.checked_sub(1).and_then(|i| self.log.get(i)) {
                Some(e) => e.received.0,
                None => return Ok(()),
            },
            Publish::Fraction(f) => {
                let floor = self.log.first().map_or(hi, |e| e.received.0 - 1);
                let from = lo.max(floor.min(hi));
                let span = i128::from(hi) - i128::from(from);
                let step = span * i128::from(f) / i128::from(u16::MAX);
                i64::try_from(i128::from(from) + step).unwrap()
            }
            Publish::Eval(t) => t.0.saturating_add(self.offset.0),
        };
        self.set(Published::open(TimeUs(target.clamp(lo, hi))))
    }

    fn advance_closure(&mut self) -> Result<(), String> {
        match self.closure {
            Closure::None | Closure::Closed => Ok(()),
            Closure::Pending(t) => {
                self.closure = Closure::OpenAt(t);
                self.set(Published::open(t))
            }
            Closure::OpenAt(t) => {
                self.closure = Closure::Closed;
                self.set(Published::closed(t))
            }
        }
    }

    fn set(&mut self, p: Published) -> Result<(), String> {
        if p.received_up_to < self.publication.received_up_to {
            return Err(format!(
                "publication moved back: {:?} after {:?}",
                p, self.publication
            ));
        }
        self.publication = p;
        Ok(())
    }
}

struct Consumer<'a> {
    ev: Evaluator<'a>,
    device: &'a eval::DeviceProfile,
    published: Vec<Published>,
    staged: Vec<Staged>,
    position: Vec<usize>,
    last_popped: Vec<Option<TimeUs>>,
    drained: Vec<bool>,
    merged: Vec<PhysicalInputEvent>,
    out: Vec<JudgeEvent>,
    watermarks: Vec<TimeUs>,
    step_ends: Vec<usize>,
}

impl Consumer<'_> {
    fn step(
        &mut self,
        producers: &mut [Producer],
        late: &[usize],
        stats: &mut Stats,
    ) -> Result<TimeUs, String> {
        let mut open = false;
        for (p, prod) in self.published.iter_mut().zip(producers.iter()) {
            if p.state != SourceState::Retired {
                *p = prod.publication;
                if matches!(prod.closure, Closure::OpenAt(_)) {
                    stats.open_at_disconnect += 1;
                }
            }
            open |= p.state == SourceState::Open;
        }
        let w = watermark(&self.published, self.device)
            .filter(|_| open)
            .ok_or("no source left open")?;
        for (prod, &k) in producers.iter_mut().zip(late) {
            let pushed = prod.push(k, stats);
            stats.late_pushed += pushed;
        }
        for (i, prod) in producers.iter_mut().enumerate() {
            let p = self.published[i];
            if p.state == SourceState::Retired {
                continue;
            }
            let up_to = p.received_up_to;
            self.drained[i] = false;
            let mut popped = 0;
            while self.last_popped[i].is_none_or(|t| t <= up_to) {
                let Some(e) = prod.queue.pop_front() else {
                    self.drained[i] = true;
                    break;
                };
                self.last_popped[i] = Some(e.received);
                if e.received > up_to {
                    stats.popped_beyond += 1;
                }
                self.staged[self.position[i]]
                    .push(e)
                    .map_err(|err| format!("staging source {i} refused {e:?}: {err:?}"))?;
                popped += 1;
            }
            if popped == 0 && !self.drained[i] {
                stats.held_back += 1;
            }
        }
        merge(&mut self.staged, self.device, w, &mut self.merged);
        for e in self.merged.drain(..) {
            if evaluation_time(&e, self.device) == w {
                stats.inputs_at_w += 1;
            }
            self.ev
                .push_input(e)
                .map_err(|err| format!("push_input({e:?}) at W {w:?}: {err:?}"))?;
        }
        if let Some(&prev) = self.watermarks.last()
            && w < prev
        {
            return Err(format!("watermark moved back: {w:?} after {prev:?}"));
        }
        self.ev
            .advance_to(w, &mut self.out)
            .map_err(|err| format!("advance_to({w:?}): {err:?}"))?;
        for i in 0..self.published.len() {
            let was = self.published[i].state;
            self.published[i].retire_if_drained(self.drained[i], &self.staged[self.position[i]]);
            if was != SourceState::Retired && self.published[i].state == SourceState::Retired {
                stats.retirements += 1;
            }
        }
        self.watermarks.push(w);
        self.step_ends.push(self.out.len());
        Ok(w)
    }

    fn fingerprint(&self, producers: &[Producer]) -> Vec<i64> {
        let mut f = vec![i64::try_from(self.out.len()).unwrap()];
        for (i, prod) in producers.iter().enumerate() {
            f.extend([
                self.published[i].received_up_to.0,
                self.published[i].state as i64,
                i64::try_from(self.staged[self.position[i]].len()).unwrap(),
                i64::try_from(prod.queue.len()).unwrap(),
                i64::try_from(prod.next).unwrap(),
            ]);
        }
        f
    }
}

pub fn live(
    chart: &Chart,
    rule: &RulePreset,
    input: &EvalInput,
    delivery: &Delivery,
) -> Result<Live, String> {
    let device = &input.device;
    let n = device.sources.len();
    let terminal = delivery.terminal;
    if delivery.capacity.len() != n || delivery.capacity.contains(&0) {
        return Err("one positive capacity per source".to_owned());
    }
    let mut order = delivery.staged_order.clone();
    order.sort_unstable();
    if order != (0..n).collect::<Vec<_>>() {
        return Err("staged_order is not a permutation".to_owned());
    }
    let mut producers: Vec<Producer> = (0..n)
        .map(|i| Producer {
            log: input
                .events
                .iter()
                .filter(|e| e.source.index() == i)
                .copied()
                .collect(),
            next: 0,
            queue: VecDeque::new(),
            capacity: delivery.capacity[i],
            publication: Published::open(TimeUs(i64::MIN)),
            closure: Closure::None,
            offset: device.sources[i].input_offset,
        })
        .collect();
    let budget = input.events.len() + n;
    let mut position = vec![0; n];
    for (pos, &i) in delivery.staged_order.iter().enumerate() {
        position[i] = pos;
    }
    let staged = delivery
        .staged_order
        .iter()
        .map(|&i| {
            Staged::with_capacity(
                SourceId(u16::try_from(i).unwrap()),
                producers[i].log.len() + 1,
            )
        })
        .collect();
    let ev = Evaluator::new(
        chart,
        rule,
        bms_model::LnMode::Ln,
        device,
        &input.start,
        input.section.as_ref(),
        budget,
    )
    .map_err(|e| format!("Evaluator::new: {e:?}"))?;
    let mut consumer = Consumer {
        ev,
        device,
        published: vec![Published::open(TimeUs(i64::MIN)); n],
        staged,
        position,
        last_popped: vec![None; n],
        drained: vec![false; n],
        merged: Vec::with_capacity(budget),
        out: Vec::new(),
        watermarks: Vec::new(),
        step_ends: Vec::new(),
    };
    let mut stats = Stats::default();
    let no_late = vec![0; n];
    for step in &delivery.steps {
        let mut late = no_late.clone();
        if !step.is_empty() {
            for (i, prod) in producers.iter_mut().enumerate() {
                let s = step[i % step.len()];
                prod.push(s.push, &mut stats);
                prod.publish(s.publish, terminal)?;
                if s.close {
                    prod.advance_closure()?;
                }
                late[i] = s.late_push;
            }
        }
        consumer.step(&mut producers, &late, &mut stats)?;
        check_queues(&producers)?;
    }
    let events = input.events.len();
    let cap = events + 4 * n + 8;
    let mut done = false;
    for _ in 0..cap {
        let before = consumer.fingerprint(&producers);
        for prod in &mut producers {
            prod.push(usize::MAX, &mut stats);
            if prod.closure == Closure::None {
                prod.publish(Publish::Highest, terminal)?;
            } else {
                prod.advance_closure()?;
            }
        }
        let w = consumer.step(&mut producers, &no_late, &mut stats)?;
        check_queues(&producers)?;
        let settled = producers
            .iter()
            .all(|p| matches!(p.closure, Closure::None | Closure::Closed));
        if w == terminal && settled && consumer.fingerprint(&producers) == before {
            done = true;
            break;
        }
    }
    if !done {
        return Err(format!(
            "the terminal phase did not settle at {terminal:?} within {cap} wakes (last W {:?})",
            consumer.watermarks.last()
        ));
    }
    Ok(Live {
        tally: *consumer.ev.tally(),
        gauges: consumer.ev.gauges().to_vec(),
        complete: consumer.ev.is_complete(),
        events: consumer.out,
        watermarks: consumer.watermarks,
        step_ends: consumer.step_ends,
        stats,
    })
}

fn check_queues(producers: &[Producer]) -> Result<(), String> {
    for (i, p) in producers.iter().enumerate() {
        if p.queue.len() > p.capacity {
            return Err(format!("source {i}'s queue is beyond its capacity"));
        }
    }
    Ok(())
}
