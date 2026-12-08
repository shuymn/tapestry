use core::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ep {
    Keyboard,
    Pad,
}

impl Ep {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Keyboard => "k",
            Self::Pad => "p",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "k" => Some(Self::Keyboard),
            "p" => Some(Self::Pad),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Done {
    pub seq: u32,
    pub handoff: u64,
    pub complete: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Association {
    pending: Option<(u32, u64)>,
    next: u32,
}

impl Association {
    #[must_use]
    pub const fn starting_at(first: u32) -> Self {
        Self {
            pending: None,
            next: first,
        }
    }

    #[must_use]
    pub const fn pending(&self) -> Option<u32> {
        match self.pending {
            Some((seq, _)) => Some(seq),
            None => None,
        }
    }

    pub const fn completed(&mut self, at: u64) -> Option<Done> {
        match self.pending.take() {
            Some((seq, handoff)) => Some(Done {
                seq,
                handoff,
                complete: at,
            }),
            None => None,
        }
    }

    pub fn revoked(&mut self) -> Option<u32> {
        self.pending.take().map(|(seq, _)| seq)
    }

    #[must_use]
    pub const fn next_seq(&self) -> u32 {
        self.next
    }

    pub const fn handed(&mut self, at: u64) -> (u32, Option<(u32, u64)>) {
        let seq = self.next;
        let old = self.pending.replace((seq, at));
        self.next = seq.wrapping_add(1);
        (seq, old)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrialRun {
    pub ep: Ep,
    pub trial: u32,
    pub k0: u32,
    pub k1: u32,
    pub probe: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    Handoff {
        ep: Ep,
        seq: u32,
        ready: u64,
        handoff: u64,
    },
    Completion {
        ep: Ep,
        seq: u32,
        at: u64,
    },
    Revoked {
        ep: Ep,
        seq: u32,
        available: bool,
        len: u16,
        at: u64,
    },
    Unacknowledged {
        ep: Ep,
        seq: u32,
        at: u64,
    },
    Dropped {
        ep: Ep,
        seq: u32,
        at: u64,
    },
    Trial(TrialRun),
    Lost {
        count: u32,
    },
    Pending {
        ep: Ep,
        seq: u32,
    },
    Flushed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub n: u32,
    pub body: Body,
}

impl fmt::Display for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.n;
        match self.body {
            Body::Handoff {
                ep,
                seq,
                ready,
                handoff,
            } => {
                write!(f, "T {n} {} {seq} R {ready} H {handoff}", ep.name())
            }
            Body::Completion { ep, seq, at } => write!(f, "C {n} {} {seq} {at}", ep.name()),
            Body::Revoked {
                ep,
                seq,
                available,
                len,
                at,
            } => {
                write!(
                    f,
                    "X {n} {} {seq} {} {len} {at}",
                    ep.name(),
                    u8::from(available)
                )
            }
            Body::Unacknowledged { ep, seq, at } => {
                write!(f, "A {n} {} {seq} {at}", ep.name())
            }
            Body::Dropped { ep, seq, at } => write!(f, "E {n} {} {seq} {at}", ep.name()),
            Body::Trial(t) => write!(
                f,
                "V {n} {} {} {} {} {}",
                t.ep.name(),
                t.trial,
                t.k0,
                t.k1,
                t.probe
            ),
            Body::Lost { count } => write!(f, "L {n} lost {count}"),
            Body::Pending { ep, seq } => write!(f, "P {n} {} {seq}", ep.name()),
            Body::Flushed => write!(f, "F {n}"),
        }
    }
}

impl Record {
    fn parse(line: &str) -> Option<Self> {
        let mut w = line.split_ascii_whitespace();
        let kind = w.next()?;
        let n = w.next()?.parse().ok()?;
        let body = match kind {
            "T" => {
                let ep = Ep::parse(w.next()?)?;
                let seq = w.next()?.parse().ok()?;
                (w.next()? == "R").then_some(())?;
                let ready = w.next()?.parse().ok()?;
                (w.next()? == "H").then_some(())?;
                let handoff = w.next()?.parse().ok()?;
                Body::Handoff {
                    ep,
                    seq,
                    ready,
                    handoff,
                }
            }
            "C" => Body::Completion {
                ep: Ep::parse(w.next()?)?,
                seq: w.next()?.parse().ok()?,
                at: w.next()?.parse().ok()?,
            },
            "X" => Body::Revoked {
                ep: Ep::parse(w.next()?)?,
                seq: w.next()?.parse().ok()?,
                available: match w.next()? {
                    "0" => false,
                    "1" => true,
                    _ => return None,
                },
                len: w.next()?.parse().ok()?,
                at: w.next()?.parse().ok()?,
            },
            "A" => Body::Unacknowledged {
                ep: Ep::parse(w.next()?)?,
                seq: w.next()?.parse().ok()?,
                at: w.next()?.parse().ok()?,
            },
            "E" => Body::Dropped {
                ep: Ep::parse(w.next()?)?,
                seq: w.next()?.parse().ok()?,
                at: w.next()?.parse().ok()?,
            },
            "V" => Body::Trial(TrialRun {
                ep: Ep::parse(w.next()?)?,
                trial: w.next()?.parse().ok()?,
                k0: w.next()?.parse().ok()?,
                k1: w.next()?.parse().ok()?,
                probe: w.next()?.parse().ok()?,
            }),
            "L" => {
                (w.next()? == "lost").then_some(())?;
                Body::Lost {
                    count: w.next()?.parse().ok()?,
                }
            }
            "P" => Body::Pending {
                ep: Ep::parse(w.next()?)?,
                seq: w.next()?.parse().ok()?,
            },
            "F" => Body::Flushed,
            _ => return None,
        };
        w.next().is_none().then_some(Self { n, body })
    }

    #[must_use]
    pub fn parse_canonical(line: &str) -> Option<Self> {
        Self::parse(line).filter(|r| crate::protocol::writes_back(r, line))
    }
}

#[derive(Debug)]
pub struct Ring<const N: usize> {
    buf: [Record; N],
    head: usize,
    len: usize,
    next_n: u32,
    lost: u32,
}

impl<const N: usize> Default for Ring<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Ring<N> {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: [Record {
                n: 0,
                body: Body::Flushed,
            }; N],
            head: 0,
            len: 0,
            next_n: 0,
            lost: 0,
        }
    }

    fn put(&mut self, body: Body) -> bool {
        let n = self.next_n;
        self.next_n = n.wrapping_add(1);
        if self.len == N {
            self.lost = self.lost.saturating_add(1);
            return false;
        }
        if let Some(slot) = self.buf.get_mut((self.head + self.len) % N) {
            *slot = Record { n, body };
            self.len += 1;
        }
        true
    }

    pub fn push(&mut self, body: Body) {
        if self.lost > 0 && self.len < N {
            let count = core::mem::take(&mut self.lost);
            self.put(Body::Lost { count });
        }
        self.put(body);
    }

    pub fn pop(&mut self) -> Option<Record> {
        if self.len == 0 {
            return None;
        }
        let r = self.buf.get(self.head).copied();
        self.head = (self.head + 1) % N;
        self.len -= 1;
        r
    }

    pub const fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
        self.lost = 0;
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[cfg(feature = "std")]
pub use check::{Check, Entry, Problem, Trace};

#[cfg(feature = "std")]
mod check {
    use std::collections::BTreeMap;

    use super::{Body, Ep, Record, TrialRun};
    use crate::report::PadReport;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Entry {
        pub ready: u64,
        pub handoff: u64,
        pub completion: Option<u64>,
        pub revoked: Option<(bool, u16)>,
        pub dropped: bool,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Problem {
        Gap { expected: u32, got: u32 },
        Lost { n: u32, count: u32 },
        Pending { ep: Ep, seq: u32 },
        NoFlush,
        Unhanded { ep: Ep, seq: u32 },
        Unresolved { ep: Ep, seq: u32 },
        Repeated { ep: Ep, seq: u32 },
        Unacknowledged { ep: Ep, seq: u32 },
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct Trace {
        pub reports: BTreeMap<(Ep, u32), Entry>,
        pub trials: Vec<TrialRun>,
    }

    #[derive(Debug, Default)]
    pub struct Check {
        next_n: Option<u32>,
        trace: Trace,
        problems: Vec<Problem>,
        flushed: bool,
    }

    impl Check {
        pub fn feed(&mut self, r: Record) {
            if let Some(expected) = self.next_n
                && r.n != expected
            {
                self.problems.push(Problem::Gap { expected, got: r.n });
            }
            self.next_n = Some(r.n.wrapping_add(1));
            self.flushed = false;
            let reports = &mut self.trace.reports;
            match r.body {
                Body::Handoff {
                    ep,
                    seq,
                    ready,
                    handoff,
                } => {
                    let new = Entry {
                        ready,
                        handoff,
                        ..Entry::default()
                    };
                    if reports.insert((ep, seq), new).is_some() {
                        self.problems.push(Problem::Repeated { ep, seq });
                    }
                }
                Body::Completion { ep, seq, at } => match reports.get_mut(&(ep, seq)) {
                    Some(e) => e.completion = Some(at),
                    None => self.problems.push(Problem::Unhanded { ep, seq }),
                },
                Body::Revoked {
                    ep,
                    seq,
                    available,
                    len,
                    ..
                } => match reports.get_mut(&(ep, seq)) {
                    Some(e) => e.revoked = Some((available, len)),
                    None => self.problems.push(Problem::Unhanded { ep, seq }),
                },
                Body::Unacknowledged { ep, seq, .. } => {
                    self.problems.push(Problem::Unacknowledged { ep, seq });
                }
                Body::Dropped { ep, seq, .. } => match reports.get_mut(&(ep, seq)) {
                    Some(e) => e.dropped = true,
                    None => self.problems.push(Problem::Unhanded { ep, seq }),
                },
                Body::Trial(t) => self.trace.trials.push(t),
                Body::Lost { count } => self.problems.push(Problem::Lost { n: r.n, count }),
                Body::Pending { ep, seq } => self.problems.push(Problem::Pending { ep, seq }),
                Body::Flushed => self.flushed = true,
            }
        }

        pub fn finish(mut self) -> Result<Trace, Vec<Problem>> {
            if !self.flushed {
                self.problems.push(Problem::NoFlush);
            }
            for (&(ep, seq), e) in &self.trace.reports {
                let pending = self.problems.contains(&Problem::Pending { ep, seq });
                if e.completion.is_none() && e.revoked.is_none() && !e.dropped && !pending {
                    self.problems.push(Problem::Unresolved { ep, seq });
                }
            }
            if self.problems.is_empty() {
                Ok(self.trace)
            } else {
                Err(self.problems)
            }
        }
    }

    impl Trace {
        pub fn check_pad_report(&self, seq: u32, report: &PadReport) -> Result<(), String> {
            let low16 = |v: u32| v & 0xFFFF;
            let low32 = |v: u64| v & 0xFFFF_FFFF;
            let this = self
                .reports
                .get(&(Ep::Pad, seq))
                .ok_or_else(|| format!("report {seq} is not in the trace"))?;
            if u32::from(report.seq) != low16(seq) {
                return Err(format!(
                    "report {seq}: sequence {} in the report",
                    report.seq
                ));
            }
            if u64::from(report.ready) != low32(this.ready) {
                return Err(format!(
                    "report {seq}: R {} vs trace {}",
                    report.ready, this.ready
                ));
            }
            let Some(before) = self.reports.get(&(Ep::Pad, seq.wrapping_sub(1))) else {
                return Ok(());
            };
            let taken = Some(before).filter(|prev| prev.completion.is_some());
            match (report.previous, taken) {
                (None, None) => Ok(()),
                (Some((h, c)), Some(prev)) => {
                    let ok = u64::from(h) == low32(prev.handoff)
                        && prev.completion.is_some_and(|pc| u64::from(c) == low32(pc));
                    if ok {
                        Ok(())
                    } else {
                        Err(format!("report {seq}: H/C {h}/{c} vs trace {prev:?}"))
                    }
                }
                (carried, traced) => Err(format!(
                    "report {seq}: previous report {} in the report, {} in the trace",
                    if carried.is_some() {
                        "present"
                    } else {
                        "absent"
                    },
                    if traced.is_some() {
                        "taken"
                    } else {
                        "not taken"
                    },
                )),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(first: u32, reports: u32) -> Vec<Done> {
        let mut a = Association::starting_at(first);
        let mut done = Vec::new();
        let mut t = 1_000;
        for _ in 0..reports {
            if a.pending().is_some() {
                done.extend(a.completed(t));
            }
            let (_, old) = a.handed(t + 10);
            assert_eq!(old, None, "handed over a pending report");
            t += 1_000;
        }
        done.extend(a.completed(t));
        done
    }

    #[test]
    fn completions_follow_their_reports_across_the_wrap() {
        let done = run(u32::MAX - 2, 6);
        let seqs: Vec<u32> = done.iter().map(|d| d.seq).collect();
        assert_eq!(seqs, [u32::MAX - 2, u32::MAX - 1, u32::MAX, 0, 1, 2]);
        assert!(done.iter().all(|d| d.complete > d.handoff));
    }

    #[test]
    fn the_first_report_has_no_predecessor() {
        let mut a = Association::default();
        assert_eq!(a.pending(), None);
        assert_eq!(a.completed(5), None);
        assert_eq!(a.handed(6), (0, None));
        assert_eq!(
            a.completed(9),
            Some(Done {
                seq: 0,
                handoff: 6,
                complete: 9
            })
        );
    }

    #[test]
    fn report_zero_after_the_wrap_completes_the_last_before_it() {
        let mut a = Association::starting_at(u32::MAX);
        assert_eq!(a.handed(1).0, u32::MAX);
        assert_eq!(a.completed(2).map(|d| d.seq), Some(u32::MAX));
        assert_eq!(a.handed(3).0, 0);
        assert_eq!(a.completed(4).map(|d| d.seq), Some(0));
    }

    #[test]
    fn a_revoked_report_leaves_nothing_pending() {
        let mut a = Association::default();
        a.handed(1);
        assert_eq!(a.revoked(), Some(0));
        assert_eq!(a.completed(2), None);
        assert_eq!(a.handed(3).0, 1);
    }

    #[test]
    fn records_round_trip_through_their_lines() {
        let bodies = [
            Body::Handoff {
                ep: Ep::Pad,
                seq: 7,
                ready: 10,
                handoff: u64::MAX,
            },
            Body::Completion {
                ep: Ep::Keyboard,
                seq: u32::MAX,
                at: 99,
            },
            Body::Revoked {
                ep: Ep::Pad,
                seq: 3,
                available: true,
                len: 18,
                at: 5,
            },
            Body::Unacknowledged {
                ep: Ep::Keyboard,
                seq: 9,
                at: 12,
            },
            Body::Dropped {
                ep: Ep::Pad,
                seq: 4,
                at: 13,
            },
            Body::Trial(TrialRun {
                ep: Ep::Pad,
                trial: 20,
                k0: u32::MAX,
                k1: 0,
                probe: u64::MAX,
            }),
            Body::Lost { count: 4 },
            Body::Pending {
                ep: Ep::Keyboard,
                seq: 1,
            },
            Body::Flushed,
        ];
        for (n, body) in (0..).zip(bodies) {
            let r = Record { n, body };
            assert_eq!(Record::parse_canonical(&r.to_string()), Some(r), "{r}");
        }
        assert_eq!(
            Record::parse_canonical("C 1 p 2 3 4"),
            None,
            "trailing field"
        );
        assert_eq!(
            Record::parse_canonical("T 1 q 2 R 3 H 4"),
            None,
            "unknown endpoint"
        );
    }

    #[test]
    fn a_non_canonical_record_is_malformed() {
        let bad = [
            "T 1 p 7 R 10 H 12 ",
            " C 1 k 2 3",
            "C 1 k 2 3\r",
            "C 1  k 2 3",
            "C\t1 k 2 3",
            "C 01 k 2 3",
            "C 1 k +2 3",
            "X 1 p 3 1 018 5",
            "F 1 ",
        ];
        for line in bad {
            assert_eq!(Record::parse_canonical(line), None, "{line:?}");
            assert!(Record::parse(line).is_some(), "{line:?}");
        }
        assert!(Record::parse_canonical("C 1 k 2 3").is_some());
    }

    #[test]
    fn a_full_ring_numbers_its_drops_and_counts_them() {
        let mut ring = Ring::<2>::new();
        for seq in 0..4 {
            ring.push(Body::Pending { ep: Ep::Pad, seq });
        }
        let mut check = Check::default();
        let mut got = Vec::new();
        while let Some(r) = ring.pop() {
            got.push(r);
        }
        ring.push(Body::Flushed);
        while let Some(r) = ring.pop() {
            got.push(r);
        }
        let ns: Vec<u32> = got.iter().map(|r| r.n).collect();
        assert_eq!(ns, [0, 1, 4, 5]);
        assert_eq!(got[2].body, Body::Lost { count: 2 });
        for r in got {
            check.feed(r);
        }
        let problems = check.finish().unwrap_err();
        assert!(problems.contains(&Problem::Gap {
            expected: 2,
            got: 4
        }));
        assert!(problems.contains(&Problem::Lost { n: 4, count: 2 }));
    }

    fn records(bodies: &[Body]) -> Check {
        let mut check = Check::default();
        for (n, &body) in (0..).zip(bodies) {
            check.feed(Record { n, body });
        }
        check
    }

    #[test]
    fn a_trace_needs_its_flush_and_every_report_resolved() {
        let t = |seq, h| Body::Handoff {
            ep: Ep::Keyboard,
            seq,
            ready: h,
            handoff: h,
        };
        let c = |seq, at| Body::Completion {
            ep: Ep::Keyboard,
            seq,
            at,
        };
        let ok = records(&[t(0, 1), c(0, 2), t(1, 3), c(1, 4), Body::Flushed])
            .finish()
            .unwrap();
        assert_eq!(ok.reports.len(), 2);
        let dropped = Body::Dropped {
            ep: Ep::Keyboard,
            seq: 0,
            at: 2,
        };
        assert_eq!(
            records(&[t(0, 1), dropped, Body::Flushed])
                .finish()
                .map(|trace| trace.reports.len()),
            Ok(1),
            "a dropped report is resolved"
        );
        assert_eq!(
            records(&[t(0, 1), c(0, 2)]).finish().unwrap_err(),
            [Problem::NoFlush]
        );
        assert_eq!(
            records(&[t(0, 1), Body::Flushed]).finish().unwrap_err(),
            [Problem::Unresolved {
                ep: Ep::Keyboard,
                seq: 0
            }]
        );
        assert_eq!(
            records(&[
                t(0, 1),
                Body::Pending {
                    ep: Ep::Keyboard,
                    seq: 0
                },
                Body::Flushed
            ])
            .finish()
            .unwrap_err(),
            [Problem::Pending {
                ep: Ep::Keyboard,
                seq: 0
            }]
        );
    }

    #[test]
    fn a_pad_report_must_agree_with_the_trace() {
        let p = |seq, h| Body::Handoff {
            ep: Ep::Pad,
            seq,
            ready: h - 5,
            handoff: h,
        };
        let c = |seq, at| Body::Completion {
            ep: Ep::Pad,
            seq,
            at,
        };
        let trace = records(&[p(0, 100), c(0, 900), p(1, 1100), c(1, 1900), Body::Flushed])
            .finish()
            .unwrap();
        let first = crate::report::PadReport {
            seq: 0,
            ready: 95,
            ..Default::default()
        };
        assert_eq!(trace.check_pad_report(0, &first), Ok(()));
        let second = crate::report::PadReport {
            seq: 1,
            ready: 1095,
            previous: Some((100, 900)),
            ..Default::default()
        };
        assert_eq!(trace.check_pad_report(1, &second), Ok(()));
        let wrong = crate::report::PadReport {
            previous: Some((100, 901)),
            ..second
        };
        assert!(trace.check_pad_report(1, &wrong).is_err());
        let missing = crate::report::PadReport {
            previous: None,
            ..second
        };
        assert!(trace.check_pad_report(1, &missing).is_err());
    }

    #[test]
    fn a_pad_report_after_the_wrap_is_checked_against_the_last_before_it() {
        let last = u32::MAX;
        let trace = records(&[
            Body::Handoff {
                ep: Ep::Pad,
                seq: last,
                ready: 5,
                handoff: 10,
            },
            Body::Completion {
                ep: Ep::Pad,
                seq: last,
                at: 20,
            },
            Body::Handoff {
                ep: Ep::Pad,
                seq: 0,
                ready: 25,
                handoff: 30,
            },
            Body::Completion {
                ep: Ep::Pad,
                seq: 0,
                at: 40,
            },
            Body::Flushed,
        ])
        .finish()
        .unwrap();
        let first = crate::report::PadReport {
            seq: 0,
            ready: 25,
            previous: Some((10, 20)),
            ..Default::default()
        };
        assert_eq!(trace.check_pad_report(0, &first), Ok(()));
        let without = crate::report::PadReport {
            previous: None,
            ..first
        };
        assert!(trace.check_pad_report(0, &without).is_err());
    }

    #[test]
    fn a_pad_report_after_a_revocation_carries_no_predecessor() {
        let trace = records(&[
            Body::Handoff {
                ep: Ep::Pad,
                seq: 0,
                ready: 1,
                handoff: 2,
            },
            Body::Completion {
                ep: Ep::Pad,
                seq: 0,
                at: 3,
            },
            Body::Handoff {
                ep: Ep::Pad,
                seq: 1,
                ready: 4,
                handoff: 5,
            },
            Body::Revoked {
                ep: Ep::Pad,
                seq: 1,
                available: true,
                len: 18,
                at: 6,
            },
            Body::Handoff {
                ep: Ep::Pad,
                seq: 2,
                ready: 7,
                handoff: 8,
            },
            Body::Completion {
                ep: Ep::Pad,
                seq: 2,
                at: 9,
            },
            Body::Flushed,
        ])
        .finish()
        .unwrap();
        let neutral = crate::report::PadReport {
            seq: 2,
            ready: 7,
            ..Default::default()
        };
        assert_eq!(trace.check_pad_report(2, &neutral), Ok(()));
        let stale = crate::report::PadReport {
            previous: Some((2, 3)),
            ..neutral
        };
        assert!(trace.check_pad_report(2, &stale).is_err());
    }
}
