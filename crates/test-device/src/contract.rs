use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::evidence::{self, Kinds, Outcome, Process, Run, Start, Stream};

pub const RUN: &str = "run.jsonl";
pub const LINK: &str = "link.jsonl";
pub const RECORDER: &str = "recorder.jsonl";
pub const RESERVATION: &str = "reservation.jsonl";
pub const SINGLE: &str = "run";
pub const INNER: &str = "inner";
pub const RUNNER: &str = "runner";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expectation {
    pub row: &'static str,
    pub binding: Binding,
    pub roles: Vec<Role>,
    pub exits: Vec<ExitRule>,
    pub records: Vec<RecordRule>,
    pub checks: Vec<CheckRule>,
    pub negative: Option<Negative>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    Run,
    Set,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Role {
    pub name: &'static str,
    pub row: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitRule {
    pub role: &'static str,
    pub process: &'static str,
    pub spawn: Option<Spawned>,
    pub exit: Exit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spawned {
    pub role: &'static str,
    pub name: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    Killed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordRule {
    pub role: &'static str,
    pub stream: &'static str,
    pub kind: &'static str,
    pub count: Count,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Count {
    Exactly(usize),
    AtLeast(usize),
}

impl Count {
    const fn admits(self, n: usize) -> bool {
        match self {
            Self::Exactly(c) => n == c,
            Self::AtLeast(c) => n >= c,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckRule {
    pub id: Cow<'static, str>,
    pub producer: &'static str,
    pub outcome: Outcome,
    pub inputs: Vec<File>,
    pub events: Vec<Event>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct File {
    pub role: &'static str,
    pub path: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub role: &'static str,
    pub stream: &'static str,
    pub kind: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Negative {
    pub mutation: &'static str,
    pub trigger: &'static str,
}

impl Expectation {
    #[must_use]
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        let roles: BTreeSet<&str> = self.roles.iter().map(|r| r.name).collect();
        if roles.len() != self.roles.len() {
            out.push("a role is declared twice".to_owned());
        }
        if self.binding == Binding::Run
            && (!roles.contains(SINGLE) || roles.iter().any(|r| ![SINGLE, INNER].contains(r)))
        {
            out.push(format!("a single run's roles are `{SINGLE}` and `{INNER}`"));
        }
        let mut named: Vec<&str> = self.exits.iter().map(|e| e.role).collect();
        named.extend(self.exits.iter().filter_map(|e| e.spawn.map(|s| s.role)));
        named.extend(self.records.iter().map(|r| r.role));
        for c in &self.checks {
            named.extend(c.inputs.iter().map(|f| f.role));
            named.extend(c.events.iter().map(|e| e.role));
        }
        for r in named {
            if !roles.contains(r) {
                out.push(format!(
                    "a rule names role `{r}`, which the row does not have"
                ));
            }
        }
        for r in &roles {
            if !self
                .exits
                .iter()
                .any(|e| e.role == *r && e.process == RUNNER)
            {
                out.push(format!("role `{r}`'s runner has no declared exit"));
            }
        }
        for e in &self.exits {
            if (e.process == RUNNER) == e.spawn.is_some() {
                out.push(format!(
                    "role `{}`'s `{}` must name the `spawn` that started it, and only a process other than the role's runner does",
                    e.role, e.process
                ));
            }
        }
        if self
            .checks
            .first()
            .is_none_or(|c| c.id != crate::provenance::CHECK)
        {
            out.push(format!(
                "the first check is not `{}`",
                crate::provenance::CHECK
            ));
        }
        let ids: BTreeSet<&str> = self.checks.iter().map(|c| &*c.id).collect();
        if ids.len() != self.checks.len() {
            out.push("a check is declared twice".to_owned());
        }
        if let Some(n) = self.negative {
            let trigger = self.checks.iter().find(|c| c.id == n.trigger);
            if trigger.is_none_or(|c| c.outcome != Outcome::Fail) {
                out.push(format!(
                    "the trigger `{}` of mutation `{}` is not a check that must fail",
                    n.trigger, n.mutation
                ));
            }
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsRole {
    pub exits: Vec<ExitRule>,
    pub records: Vec<RecordRule>,
    pub checks: Vec<CheckRule>,
}

impl Expectation {
    #[must_use]
    pub fn as_role(&self, role: &'static str) -> Option<AsRole> {
        if self.binding != Binding::Run || self.roles.iter().any(|r| r.name != SINGLE) {
            return None;
        }
        let name = |r: &'static str| if r == SINGLE { role } else { r };
        let exits = self
            .exits
            .iter()
            .map(|e| ExitRule {
                role: name(e.role),
                spawn: e.spawn.map(|s| Spawned {
                    role: name(s.role),
                    ..s
                }),
                ..*e
            })
            .collect();
        let records = self
            .records
            .iter()
            .map(|r| RecordRule {
                role: name(r.role),
                ..*r
            })
            .collect();
        let checks = self
            .checks
            .iter()
            .filter(|c| c.id != crate::provenance::CHECK)
            .map(|c| CheckRule {
                id: Cow::Owned(format!("{role}/{}", c.id)),
                producer: c.producer,
                outcome: c.outcome,
                inputs: c
                    .inputs
                    .iter()
                    .map(|f| File {
                        role: name(f.role),
                        path: f.path,
                    })
                    .collect(),
                events: c
                    .events
                    .iter()
                    .map(|e| Event {
                        role: name(e.role),
                        ..*e
                    })
                    .collect(),
            })
            .collect();
        Some(AsRole {
            exits,
            records,
            checks,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub mismatches: Vec<String>,
    pub notes: Vec<String>,
}

impl Report {
    #[must_use]
    pub const fn ok(&self) -> bool {
        self.mismatches.is_empty()
    }

    #[must_use]
    pub fn last_line(&self, row: &str) -> String {
        if self.ok() {
            format!("CONTRACT {row} ok")
        } else {
            format!("CONTRACT {row} mismatch {}", self.mismatches.len())
        }
    }

    fn add(&mut self, m: impl Into<String>) {
        self.mismatches.push(m.into());
    }
}

struct Bound {
    name: &'static str,
    dir: String,
    run: String,
    row: &'static str,
    build: String,
    set: Option<String>,
}

#[derive(Debug)]
enum Usable<R> {
    Sealed(Stream<R>),
    Missing,
    Not(String),
}

impl<R> Usable<R> {
    const fn stream(&self) -> Option<&Stream<R>> {
        match self {
            Self::Sealed(s) => Some(s),
            _ => None,
        }
    }

    fn why(&self) -> String {
        match self {
            Self::Sealed(_) => "sealed".to_owned(),
            Self::Missing => "missing".to_owned(),
            Self::Not(why) => why.clone(),
        }
    }
}

struct Raw<R> {
    sha: String,
    parsed: Result<Stream<R>, evidence::Error>,
}

struct Seen {
    dir: String,
    start: Start,
    run: Stream<Run>,
    run_sha: String,
    link: Option<Raw<evidence::Link>>,
    recorder: Option<Raw<evidence::Recorder>>,
    seals: BTreeMap<String, String>,
}

impl Seen {
    fn spawned(&self, name: &str) -> Result<Process, String> {
        let mut of = self.run.records.iter().filter_map(|r| match r {
            Run::Spawn(c) if c.name == name => Some(c.process),
            _ => None,
        });
        match (of.next(), of.next()) {
            (Some(p), None) => Ok(p),
            (None, _) => Err(format!("records no `spawn` of `{name}`")),
            (Some(_), Some(_)) => Err(format!("records `{name}` spawned twice")),
        }
    }

    fn writer(&self, path: &str) -> Result<Process, String> {
        if path == RECORDER {
            self.spawned("recorder")
        } else {
            Ok(self.start.process)
        }
    }

    fn foreign(&self, path: &str) -> Option<String> {
        let (run, process) = match path {
            LINK => match self.link.as_ref()?.parsed.as_ref().ok()?.records.first()? {
                evidence::Link::Open(o) => (o.run.clone(), o.process),
                _ => return None,
            },
            RECORDER => match self
                .recorder
                .as_ref()?
                .parsed
                .as_ref()
                .ok()?
                .records
                .first()?
            {
                evidence::Recorder::Ready(r) => (r.run.clone(), r.process),
                _ => return None,
            },
            _ => return None,
        };
        if run != self.start.run {
            return Some(format!(
                "its first record names run `{run}`, not `{}`",
                self.start.run
            ));
        }
        match self.writer(path) {
            Ok(w) if w == process => None,
            Ok(w) => Some(format!(
                "its first record names process {process:?}, not its writer {w:?}"
            )),
            Err(why) => Some(format!("its writer is not known: the run {why}")),
        }
    }

    fn last_q(&self, path: &str) -> Option<i64> {
        fn last<R: Kinds>(s: &Stream<R>) -> Option<i64> {
            s.records.iter().filter_map(Kinds::q).max()
        }
        if self.foreign(path).is_some() {
            return None;
        }
        match path {
            RUN => last(&self.run),
            LINK => last(self.link.as_ref()?.parsed.as_ref().ok()?),
            RECORDER => last(self.recorder.as_ref()?.parsed.as_ref().ok()?),
            _ => None,
        }
    }
}

struct Observed<'a> {
    role: &'a str,
    cut: i32,
    at: usize,
    exit: &'a evidence::Exit,
}

fn observed<'a>(seen: &'a BTreeMap<&str, Seen>) -> Vec<Observed<'a>> {
    seen.iter()
        .flat_map(|(role, s)| {
            s.run
                .records
                .iter()
                .enumerate()
                .filter_map(move |(at, r)| match r {
                    Run::Exit(exit) => Some(Observed {
                        role,
                        cut: s.start.cut,
                        at,
                        exit,
                    }),
                    _ => None,
                })
        })
        .collect()
}

fn holds(seen: &BTreeMap<&str, Seen>, child: Process, w: Process) -> bool {
    let mut open = vec![child];
    let mut done: Vec<Process> = Vec::new();
    while let Some(p) = open.pop() {
        if p == w {
            return true;
        }
        if done.contains(&p) {
            continue;
        }
        done.push(p);
        for s in seen.values().filter(|s| s.start.process == p) {
            for r in &s.run.records {
                if let Run::Spawn(c) = r {
                    open.push(c.process);
                }
            }
        }
    }
    false
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Ending {
    Whole,
    Cut { by: String, at: usize },
    Ambiguous(String),
}

fn ending(
    seen: &BTreeMap<&str, Seen>,
    exits: &[Observed],
    w: Process,
    last: Option<i64>,
) -> Ending {
    let of: Vec<&Observed> = exits.iter().filter(|o| o.exit.process == w).collect();
    if let Some(first) = of.first()
        && of.iter().any(|o| o.exit.code != first.exit.code)
    {
        return Ending::Ambiguous(format!(
            "the exit codes recorded for process {} disagree",
            w.pid
        ));
    }
    if let Some(last) = last
        && let Some(o) = of.iter().find(|o| o.exit.q < last)
    {
        return Ending::Ambiguous(format!(
            "process {}'s end is observed at {}, before its last record at {last}",
            w.pid, o.exit.q
        ));
    }
    let Some(o) = of.iter().find(|o| o.exit.code == o.cut) else {
        return Ending::Whole;
    };
    let Some(s) = seen.get(o.role) else {
        return Ending::Whole;
    };
    let kill = s.run.records[..o.at].iter().find_map(|r| match r {
        Run::Kill(k) if holds(seen, k.process, w) => Some(k),
        _ => None,
    });
    let Some(kill) = kill else {
        return Ending::Ambiguous(format!(
            "role `{}` observed process {} end with its cut code, without its kill before",
            o.role, w.pid
        ));
    };
    if o.exit.q < kill.q {
        return Ending::Ambiguous(format!(
            "role `{}` observed process {} end at {}, before its kill at {}",
            o.role, w.pid, o.exit.q, kill.q
        ));
    }
    Ending::Cut {
        by: o.role.to_owned(),
        at: o.at,
    }
}

type Endings = Vec<(Process, Ending)>;

fn ending_of(endings: &Endings, w: Process) -> Ending {
    endings
        .iter()
        .find(|(p, _)| *p == w)
        .map_or(Ending::Whole, |(_, e)| e.clone())
}

fn endings(seen: &BTreeMap<&str, Seen>, exits: &[Observed]) -> Endings {
    let mut processes: Vec<Process> = Vec::new();
    for s in seen.values() {
        processes.push(s.start.process);
        for r in &s.run.records {
            if let Run::Spawn(c) = r {
                processes.push(c.process);
            }
        }
    }
    let mut out = Endings::new();
    for w in processes {
        if out.iter().any(|(p, _)| *p == w) {
            continue;
        }
        let last = seen
            .values()
            .flat_map(|s| {
                [RUN, LINK, RECORDER]
                    .into_iter()
                    .filter(move |path| s.writer(path) == Ok(w))
                    .filter_map(move |path| s.last_q(path))
            })
            .max();
        out.push((w, ending(seen, exits, w, last)));
    }
    out
}

struct Evidence {
    id: String,
    seen: BTreeMap<&'static str, Seen>,
    endings: Endings,
    runs: BTreeMap<&'static str, bool>,
    usable: BTreeMap<&'static str, Streams>,
}

#[derive(Debug, Default)]
pub struct Standing {
    streams: BTreeMap<(String, String), Result<(), String>>,
    problems: Vec<String>,
}

impl Standing {
    pub fn of(&self, role: &str, stream: &str) -> Result<(), String> {
        match self.streams.get(&(role.to_owned(), stream.to_owned())) {
            Some(r) => r.clone(),
            None if self.problems.is_empty() => Err(format!("role `{role}` is not bound")),
            None => Err(self.problems.join("; ")),
        }
    }
}

#[must_use]
pub fn standing(e: &Expectation, dir: &Path, runner: &str) -> Standing {
    let mut report = Report::default();
    let Some(ev) = evidence(e, dir, runner, &mut report) else {
        return Standing {
            streams: BTreeMap::new(),
            problems: report.mismatches,
        };
    };
    let mut streams = BTreeMap::new();
    for (role, finished) in &ev.runs {
        let run = if *finished {
            Ok(())
        } else {
            Err(format!("role `{role}`: {RUN} is unfinished"))
        };
        streams.insert(((*role).to_owned(), RUN.to_owned()), run);
    }
    for (role, (link, recorder)) in &ev.usable {
        let of = |u: Result<(), String>, name: &str| {
            u.map_err(|why| format!("role `{role}`: {name}: {why}"))
        };
        let link = of(link.stream().map(drop).ok_or_else(|| link.why()), LINK);
        let recorder = of(
            recorder.stream().map(drop).ok_or_else(|| recorder.why()),
            RECORDER,
        );
        streams.insert(((*role).to_owned(), LINK.to_owned()), link);
        streams.insert(((*role).to_owned(), RECORDER.to_owned()), recorder);
    }
    Standing {
        streams,
        problems: Vec::new(),
    }
}

#[must_use]
pub fn check(e: &Expectation, dir: &Path, runner: &str) -> Report {
    let mut report = Report::default();
    for p in e.problems() {
        report.add(format!("the expectation: {p}"));
    }
    if !report.ok() {
        return report;
    }
    let Some(ev) = evidence(e, dir, runner, &mut report) else {
        return report;
    };
    let exits = observed(&ev.seen);
    let view = View {
        seen: &ev.seen,
        usable: &ev.usable,
    };
    check_exits(e, &ev.seen, &exits, &ev.endings, &mut report);
    check_records(e, &view, &mut report);
    check_verdicts(e, dir, &ev.id, &view, &mut report);
    report
}

fn evidence(e: &Expectation, dir: &Path, runner: &str, report: &mut Report) -> Option<Evidence> {
    let (bound, id, mut root) = bind(e, dir, report)?;
    let mut seen: BTreeMap<&'static str, Seen> = BTreeMap::new();
    for b in &bound {
        let raw = if b.dir.is_empty() { root.take() } else { None };
        if let Some(s) = read_role(b, dir, raw, runner, report) {
            seen.insert(b.name, s);
        }
    }
    check_runs(&seen, report);
    let endings = endings(&seen, &observed(&seen));
    seals(&mut seen, &endings, report);
    let mut usable: BTreeMap<&'static str, Streams> = BTreeMap::new();
    let mut runs: BTreeMap<&'static str, bool> = BTreeMap::new();
    for (role, s) in &seen {
        let end_of = |path: &str| match s.writer(path) {
            Ok(w) => ending_of(&endings, w),
            Err(why) => Ending::Ambiguous(format!("its writer is not known: the run {why}")),
        };
        runs.insert(role, finished(role, RUN, &s.run, &end_of(RUN), report));
        let link = s.link.as_ref().map_or(Usable::Missing, |raw| {
            usable_of(role, LINK, raw, s, &end_of(LINK), report)
        });
        if let Some(l) = link.stream() {
            link_errors(role, l, report);
        }
        let recorder = s.recorder.as_ref().map_or(Usable::Missing, |raw| {
            usable_of(role, RECORDER, raw, s, &end_of(RECORDER), report)
        });
        let dropped = [
            (RUN, s.run.dropped.as_deref()),
            (LINK, link.stream().and_then(|l| l.dropped.as_deref())),
            (
                RECORDER,
                recorder.stream().and_then(|r| r.dropped.as_deref()),
            ),
        ];
        for (name, line) in dropped {
            if let Some(line) = line {
                report.notes.push(format!(
                    "role `{role}`: {name}: dropped the unterminated last line {line:?}"
                ));
            }
        }
        for r in &s.run.records {
            if let Run::End(end) = r {
                for error in &end.errors {
                    report.add(format!("role `{role}`: the runner's error: {error}"));
                }
            }
        }
        usable.insert(role, (link, recorder));
    }
    Some(Evidence {
        id,
        seen,
        endings,
        runs,
        usable,
    })
}

struct View<'a> {
    seen: &'a BTreeMap<&'a str, Seen>,
    usable: &'a BTreeMap<&'a str, Streams>,
}

type Streams = (Usable<evidence::Link>, Usable<evidence::Recorder>);

impl View<'_> {
    fn count(&self, role: &str, stream: &str, kind: &str) -> Result<usize, String> {
        let s = self.seen.get(role).ok_or("its run is not read")?;
        let (link, recorder) = self.usable.get(role).ok_or("its run is not read")?;
        match stream {
            RUN => Ok(s.run.of(kind).count()),
            LINK => link
                .stream()
                .map(|l| l.of(kind).count())
                .ok_or_else(|| link.why()),
            RECORDER => recorder
                .stream()
                .map(|r| r.of(kind).count())
                .ok_or_else(|| recorder.why()),
            _ => Err("no such stream".to_owned()),
        }
    }
}

type Binds = (Vec<Bound>, String, Option<Raw<Run>>);

fn bind(e: &Expectation, dir: &Path, report: &mut Report) -> Option<Binds> {
    let role_row = |name: &str| e.roles.iter().find(|r| r.name == name).map(|r| r.row);
    match e.binding {
        Binding::Set => {
            let set = read_file::<evidence::Reservation>(dir, RESERVATION, report)?;
            set.finished(false)
                .map_err(|err| report.add(format!("{RESERVATION}: {err}")))
                .ok()?;
            let Some(evidence::Reservation::Reserved(set)) = set.records.into_iter().next() else {
                return None;
            };
            if set.row != e.row {
                report.add(format!(
                    "{RESERVATION} reserves row `{}`, not `{}`",
                    set.row, e.row
                ));
                return None;
            }
            let mut out = Vec::new();
            for r in &set.roles {
                let Some(role) = e.roles.iter().find(|x| x.name == r.role) else {
                    report.add(format!(
                        "{RESERVATION} reserves role `{}`, which the row does not have",
                        r.role
                    ));
                    continue;
                };
                if out.iter().any(|b: &Bound| b.name == role.name) {
                    report.add(format!("{RESERVATION} reserves role `{}` twice", r.role));
                    continue;
                }
                if r.row != role.row {
                    report.add(format!(
                        "{RESERVATION} reserves role `{}` for row `{}`, not `{}`",
                        r.role, r.row, role.row
                    ));
                }
                if !one_segment(&r.dir) {
                    report.add(format!(
                        "{RESERVATION}: role `{}`'s folder `{}` is not a folder name",
                        r.role, r.dir
                    ));
                    continue;
                }
                out.push(Bound {
                    name: role.name,
                    dir: r.dir.clone(),
                    run: r.run.clone(),
                    row: role.row,
                    build: set.build.clone(),
                    set: Some(set.set.clone()),
                });
            }
            for role in &e.roles {
                if !set.roles.iter().any(|r| r.role == role.name) {
                    report.add(format!(
                        "{RESERVATION} does not reserve role `{}`",
                        role.name
                    ));
                }
            }
            Some((out, set.set, None))
        }
        Binding::Run => {
            let raw = read_raw::<Run>(dir, RUN, report)?;
            let start = match &raw.parsed {
                Ok(run) => match run.records.first() {
                    Some(Run::Start(start)) => start.clone(),
                    _ => return None,
                },
                Err(err) => {
                    report.add(format!("{}: {err}", dir.join(RUN).display()));
                    return None;
                }
            };
            let mut out = vec![Bound {
                name: SINGLE,
                dir: String::new(),
                run: start.run.clone(),
                row: role_row(SINGLE)?,
                build: start.build.clone(),
                set: None,
            }];
            match (role_row(INNER), &start.inner) {
                (Some(row), Some(inner)) => {
                    if inner.role != INNER || inner.row != row || !one_segment(&inner.dir) {
                        report.add(format!(
                            "the run's `start` reserves {inner:?}, not role `{INNER}` of row `{row}` in a folder of its own"
                        ));
                        return Some((out, start.run.clone(), Some(raw)));
                    }
                    out.push(Bound {
                        name: INNER,
                        dir: inner.dir.clone(),
                        run: inner.run.clone(),
                        row,
                        build: start.build.clone(),
                        set: Some(start.run.clone()),
                    });
                }
                (Some(_), None) => {
                    report.add(format!("the run's `start` reserves no `{INNER}` run"))
                }
                (None, Some(inner)) => report.add(format!(
                    "the run's `start` reserves {inner:?}, which the row does not have"
                )),
                (None, None) => {}
            }
            Some((out, start.run.clone(), Some(raw)))
        }
    }
}

fn read_role(
    b: &Bound,
    dir: &Path,
    raw: Option<Raw<Run>>,
    runner: &str,
    report: &mut Report,
) -> Option<Seen> {
    let folder = dir.join(&b.dir);
    let at = |name: &str| {
        if b.dir.is_empty() {
            name.to_owned()
        } else {
            format!("{}/{name}", b.dir)
        }
    };
    let Some(raw) = raw.or_else(|| read_raw::<Run>(&folder, RUN, report)) else {
        report.add(format!("role `{}` has no readable {}", b.name, at(RUN)));
        return None;
    };
    let run = match raw.parsed {
        Ok(run) => run,
        Err(err) => {
            report.add(format!("{}: {err}", folder.join(RUN).display()));
            report.add(format!("role `{}` has no readable {}", b.name, at(RUN)));
            return None;
        }
    };
    let Some(Run::Start(start)) = run.records.first().cloned() else {
        return None;
    };
    let want = [
        ("run id", start.run.as_str(), b.run.as_str()),
        ("role", start.role.as_str(), b.name),
        ("row", start.row.as_str(), b.row),
        ("build", start.build.as_str(), b.build.as_str()),
        ("runner commit", start.commit.as_str(), runner),
        (
            "set",
            start.set.as_deref().unwrap_or("none"),
            b.set.as_deref().unwrap_or("none"),
        ),
    ];
    for (what, got, reserved) in want {
        if got != reserved {
            report.add(format!(
                "role `{}`: {} names {what} `{got}`, the reservation `{reserved}`",
                b.name,
                at(RUN)
            ));
        }
    }
    if !is_hex(&start.run, 32) {
        report.add(format!(
            "role `{}`: the run id `{}` is not 32 lowercase hex digits",
            b.name, start.run
        ));
    }
    if !(0x4000_0000..=0x7FFF_FFFF).contains(&start.cut) {
        report.add(format!(
            "role `{}`: the cut code {:#x} is not 0x40000000 plus 30 bits",
            b.name, start.cut
        ));
    }
    let link = folder
        .join(LINK)
        .exists()
        .then(|| read_raw::<evidence::Link>(&folder, LINK, report))
        .flatten();
    let recorder = folder
        .join(RECORDER)
        .exists()
        .then(|| read_raw::<evidence::Recorder>(&folder, RECORDER, report))
        .flatten();
    Some(Seen {
        dir: b.dir.clone(),
        start,
        run,
        run_sha: raw.sha,
        link,
        recorder,
        seals: BTreeMap::new(),
    })
}

fn check_runs(seen: &BTreeMap<&str, Seen>, report: &mut Report) {
    if let (Some(outer), Some(inner)) = (seen.get(SINGLE), seen.get(INNER)) {
        match outer.spawned(INNER) {
            Ok(p) if p == inner.start.process => {}
            Ok(p) => report.add(format!(
                "role `{INNER}`'s runner is process {:?}, not the process role `{SINGLE}` spawned as `{INNER}`, {p:?}",
                inner.start.process
            )),
            Err(why) => report.add(format!("role `{SINGLE}` {why}")),
        }
    }
    for (role, s) in seen {
        for r in &s.run.records {
            if let Run::Kill(k) = r
                && s.spawned(&k.name) != Ok(k.process)
            {
                report.add(format!(
                    "role `{role}` kills `{}` as process {:?}, not a child it spawned under that name",
                    k.name, k.process
                ));
            }
        }
        if seen
            .iter()
            .any(|(other, t)| other != role && t.start.cut == s.start.cut)
        {
            report.add(format!(
                "role `{role}`'s cut code {:#x} is another runner's too",
                s.start.cut
            ));
        }
    }
}

fn seals(seen: &mut BTreeMap<&str, Seen>, endings: &Endings, report: &mut Report) {
    let mut found: Vec<(&str, String, String)> = Vec::new();
    for (role, s) in seen.iter() {
        for (at, r) in s.run.records.iter().enumerate() {
            let Run::Seal(seal) = r else { continue };
            let well_formed = is_path(&seal.path) && is_hex(&seal.sha256, 64);
            let target = seen
                .get_key_value(seal.role.as_str())
                .filter(|(_, t)| t.start.run == seal.run && well_formed);
            let bound = target.filter(|(name, t)| match t.writer(&seal.path) {
                Ok(w) => match ending_of(endings, w) {
                    Ending::Cut { by, at: seen_at } => by == *role && seen_at < at,
                    Ending::Whole | Ending::Ambiguous(_) => **name == *role,
                },
                Err(_) => false,
            });
            match bound {
                Some((name, _)) => found.push((name, seal.path.clone(), seal.sha256.clone())),
                None => report.add(format!(
                    "role `{role}`: a seal not of this run's own files, nor by the runner that cut the file's writer short after it observed the end: {seal:?}"
                )),
            }
        }
    }
    for (role, path, sha) in found {
        let Some(s) = seen.get_mut(role) else {
            continue;
        };
        if s.seals.insert(path.clone(), sha).is_some() {
            report.add(format!("role `{role}`: `{path}` is sealed twice"));
        }
    }
}

fn usable_of<R: Kinds + Clone>(
    role: &str,
    name: &str,
    raw: &Raw<R>,
    s: &Seen,
    ending: &Ending,
    report: &mut Report,
) -> Usable<R> {
    let stream = match &raw.parsed {
        Ok(stream) => stream,
        Err(err) => {
            report.add(format!("role `{role}`: {name}: {err}"));
            return Usable::Not(format!("unreadable: {err}"));
        }
    };
    if let Some(why) = s.foreign(name) {
        report.add(format!("role `{role}`: {name} is not this run's: {why}"));
        return Usable::Not(format!("not this run's: {why}"));
    }
    if !finished(role, name, stream, ending, report) {
        return Usable::Not("unfinished".to_owned());
    }
    match s.seals.get(name) {
        Some(seal) if *seal == raw.sha => Usable::Sealed(stream.clone()),
        Some(seal) => Usable::Not(format!(
            "its bytes have sha256 {}, unlike its seal {seal}",
            raw.sha
        )),
        None => Usable::Not("unsealed".to_owned()),
    }
}

fn link_errors(role: &str, link: &Stream<evidence::Link>, report: &mut Report) {
    for r in &link.records {
        let what = match r {
            evidence::Link::Lost(e) => format!("lost: {}", e.error),
            evidence::Link::Refused(e) => format!("refused: {}", e.error),
            evidence::Link::End(end) if !end.problems.is_empty() => {
                format!("problems at its end: {}", end.problems.join("; "))
            }
            _ => continue,
        };
        report.add(format!("role `{role}`: {LINK} records an error: {what}"));
    }
}

fn read_raw<R: Kinds>(dir: &Path, name: &str, report: &mut Report) -> Option<Raw<R>> {
    let bytes = fs::read(dir.join(name))
        .map_err(|e| report.add(format!("{}: {e}", dir.join(name).display())))
        .ok()?;
    Some(Raw {
        sha: hex(&Sha256::digest(&bytes)),
        parsed: evidence::read(&bytes),
    })
}

fn read_file<R: Kinds>(dir: &Path, name: &str, report: &mut Report) -> Option<Stream<R>> {
    let raw = read_raw(dir, name, report)?;
    raw.parsed
        .map_err(|e| report.add(format!("{}: {e}", dir.join(name).display())))
        .ok()
}

fn finished<R: Kinds>(
    role: &str,
    name: &str,
    s: &Stream<R>,
    ending: &Ending,
    report: &mut Report,
) -> bool {
    if let Ending::Ambiguous(why) = ending
        && (!s.ended || s.dropped.is_some())
    {
        report.add(format!(
            "role `{role}`: {name}: the stream stops short and its writer's end is ambiguous: {why}"
        ));
        return false;
    }
    match s.finished(matches!(ending, Ending::Cut { .. })) {
        Ok(()) => true,
        Err(e) => {
            report.add(format!("role `{role}`: {name}: {e}"));
            false
        }
    }
}

fn check_exits(
    e: &Expectation,
    seen: &BTreeMap<&str, Seen>,
    exits: &[Observed],
    endings: &Endings,
    report: &mut Report,
) {
    for rule in &e.exits {
        let Some(s) = seen.get(rule.role) else {
            continue;
        };
        let name = format!("role `{}`'s {}", rule.role, rule.process);
        if rule.process == RUNNER {
            let end = s.run.records.iter().find_map(|r| match r {
                Run::End(end) => Some(end.exit),
                _ => None,
            });
            match (rule.exit, end, ending_of(endings, s.start.process)) {
                (Exit::Code(c), Some(got), Ending::Whole) if got == c => {}
                (Exit::Killed, _, Ending::Cut { by, .. }) if by != rule.role => {}
                (Exit::Killed, _, _) => report.add(format!(
                    "{name} must be killed, and no other runner observed it end with that runner's cut code after its kill"
                )),
                (want, got, ending) => report.add(format!(
                    "{name} exits {want:?}, the run shows end {got:?} and {ending:?}"
                )),
            }
            continue;
        }
        let Some(spawn) = rule.spawn else {
            continue;
        };
        let child = match seen.get(spawn.role).map(|t| t.spawned(spawn.name)) {
            Some(Ok(p)) => p,
            Some(Err(why)) => {
                report.add(format!("{name}: role `{}` {why}", spawn.role));
                continue;
            }
            None => continue,
        };
        let records: Vec<&Observed> = exits
            .iter()
            .filter(|o| o.role == rule.role && o.exit.name == rule.process)
            .collect();
        for x in &records {
            if x.exit.process != child {
                report.add(format!(
                    "{name}'s exit names process {:?}, not the process role `{}` spawned as `{}`, {child:?}",
                    x.exit.process, spawn.role, spawn.name
                ));
            }
        }
        let ending = ending_of(endings, child);
        let cut_by_observer = matches!(&ending, Ending::Cut { by, .. } if by == rule.role);
        match (rule.exit, records.as_slice()) {
            (Exit::Code(c), [x])
                if x.exit.process == child
                    && x.exit.code == c
                    && c != x.cut
                    && !matches!(ending, Ending::Ambiguous(_)) => {}
            (Exit::Killed, [x]) if x.exit.process == child && cut_by_observer => {}
            (Exit::Killed, []) => report.add(format!(
                "{name} must be killed, and its runner observed no exit of it"
            )),
            (want, got) => report.add(format!(
                "{name} exits {want:?}, the run observed {:?} and {:?}",
                got.iter().map(|o| o.exit).collect::<Vec<_>>(),
                ending_of(endings, child)
            )),
        }
    }
    for o in exits {
        if !e
            .exits
            .iter()
            .any(|r| r.role == o.role && r.process == o.exit.name)
        {
            report.add(format!(
                "role `{}` observed the exit of `{}`, which the row does not declare",
                o.role, o.exit.name
            ));
        }
        if seen
            .get(o.role)
            .is_some_and(|s| o.exit.process == s.start.process)
        {
            report.add(format!(
                "role `{}`'s runner records its own exit as `{}`",
                o.role, o.exit.name
            ));
        }
    }
}

fn check_records(e: &Expectation, view: &View, report: &mut Report) {
    for rule in &e.records {
        if !view.seen.contains_key(rule.role) {
            continue;
        }
        match view.count(rule.role, rule.stream, rule.kind) {
            Ok(n) if rule.count.admits(n) => {}
            Ok(n) => report.add(format!(
                "role `{}`'s {} holds {n} `{}` records, the row expects {:?}",
                rule.role, rule.stream, rule.kind, rule.count
            )),
            Err(why) => report.add(format!(
                "role `{}`'s {} is not evidence ({why}), the row expects {:?} `{}` records",
                rule.role, rule.stream, rule.count, rule.kind
            )),
        }
    }
}

fn held_incomplete(rule: &CheckRule, view: &View) -> Option<String> {
    let recorders = rule
        .inputs
        .iter()
        .filter(|f| f.path == RECORDER)
        .map(|f| f.role)
        .chain(
            rule.events
                .iter()
                .filter(|e| e.stream == RECORDER)
                .map(|e| e.role),
        );
    for role in recorders {
        if let Ok(n @ 1..) = view.count(role, RECORDER, "error") {
            return Some(format!(
                "role `{role}`'s {RECORDER} has {n} recorder errors"
            ));
        }
    }
    for ev in &rule.events {
        match view.count(ev.role, ev.stream, ev.kind) {
            Ok(0) => {
                return Some(format!(
                    "role `{}`'s {} holds no `{}` record",
                    ev.role, ev.stream, ev.kind
                ));
            }
            Ok(_) => {}
            Err(why) => {
                return Some(format!(
                    "role `{}`'s {} is not evidence: {why}",
                    ev.role, ev.stream
                ));
            }
        }
    }
    None
}

fn check_verdicts(e: &Expectation, dir: &Path, id: &str, view: &View, report: &mut Report) {
    let mut verdicts: BTreeMap<String, Vec<evidence::Verdict>> = BTreeMap::new();
    let names = match fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(|d| d.ok()?.file_name().into_string().ok())
            .filter(|n| n.starts_with("verdicts-") && n.ends_with(".jsonl"))
            .collect::<BTreeSet<_>>(),
        Err(err) => {
            report.add(format!("{}: {err}", dir.display()));
            return;
        }
    };
    for name in names {
        let producer = &name["verdicts-".len()..name.len() - ".jsonl".len()];
        let Some(file) = read_file::<evidence::Verdict>(dir, &name, report) else {
            continue;
        };
        if let Err(err) = file.finished(false) {
            report.add(format!("{name}: {err}"));
        }
        for v in file.records {
            if v.producer.name != producer {
                report.add(format!(
                    "{name}: check `{}` is produced by `{}`",
                    v.check, v.producer.name
                ));
            }
            if v.row != e.row {
                report.add(format!("{name}: check `{}` is of row `{}`", v.check, v.row));
            }
            if v.run != id {
                report.add(format!(
                    "{name}: check `{}` judges run `{}`, not this run's `{id}`",
                    v.check, v.run
                ));
            }
            verdicts.entry(v.check.clone()).or_default().push(v);
        }
    }
    for rule in &e.checks {
        match verdicts.remove(&*rule.id).as_deref() {
            None | Some([]) => report.add(format!("check `{}` is missing", rule.id)),
            Some([v]) => check_one(rule, v, dir, view, report),
            Some(more) => report.add(format!("check `{}` has {} verdicts", rule.id, more.len())),
        }
    }
    for id in verdicts.keys() {
        report.add(format!("check `{id}` is not the row's"));
    }
}

fn check_one(
    rule: &CheckRule,
    v: &evidence::Verdict,
    dir: &Path,
    view: &View,
    report: &mut Report,
) {
    let id = &rule.id;
    if v.producer.name != rule.producer {
        report.add(format!(
            "check `{id}` is produced by `{}`, the row declares `{}`",
            v.producer.name, rule.producer
        ));
    }
    if v.outcome != rule.outcome {
        report.add(format!(
            "check `{id}` is {:?}, the row expects {:?}: {}",
            v.outcome, rule.outcome, v.detail
        ));
    }
    if let Some(why) = held_incomplete(rule, view)
        && v.outcome != Outcome::Incomplete
    {
        report.add(format!(
            "check `{id}` is {:?}, but its evidence is incomplete: {why}",
            v.outcome
        ));
    }
    let declared: BTreeSet<(&str, &str)> = rule.inputs.iter().map(|f| (f.role, f.path)).collect();
    let read: Vec<(&str, &str)> = v
        .inputs
        .iter()
        .map(|i| (i.role.as_str(), i.path.as_str()))
        .collect();
    let read_set: BTreeSet<(&str, &str)> = read.iter().copied().collect();
    if read_set != declared || read.len() != read_set.len() {
        let mut m = format!("check `{id}` read");
        for (role, path) in &read {
            let _ = write!(m, " {role}/{path}");
        }
        m.push_str(", not exactly its declared files");
        for f in &rule.inputs {
            let _ = write!(m, " {}/{}", f.role, f.path);
        }
        report.add(m);
    }
    for f in &rule.inputs {
        let Some(sealed) = seal_of(f, view, dir, report) else {
            continue;
        };
        if let Some(i) = v
            .inputs
            .iter()
            .find(|i| i.role == f.role && i.path == f.path)
            && i.sha256 != sealed
        {
            report.add(format!(
                "check `{id}` read {}/{} with sha256 {}, its seal is {sealed}",
                f.role, f.path, i.sha256
            ));
        }
    }
}

fn seal_of(f: &File, view: &View, dir: &Path, report: &mut Report) -> Option<String> {
    let s = view.seen.get(f.role)?;
    if f.path == RUN {
        return Some(s.run_sha.clone());
    }
    let (link, recorder) = view.usable.get(f.role)?;
    let why = match f.path {
        LINK => link.stream().is_none().then(|| link.why()),
        RECORDER => recorder.stream().is_none().then(|| recorder.why()),
        _ => None,
    };
    if let Some(why) = why {
        report.add(format!("{}/{} is not evidence: {why}", f.role, f.path));
        return None;
    }
    let Some(sealed) = s.seals.get(f.path) else {
        report.add(format!("{}/{} has no seal", f.role, f.path));
        return None;
    };
    if matches!(f.path, LINK | RECORDER) {
        return Some(sealed.clone());
    }
    let actual = fs::read(dir.join(&s.dir).join(f.path)).map(|b| hex(&Sha256::digest(b)));
    match actual {
        Ok(a) if a == *sealed => {}
        Ok(a) => report.add(format!(
            "{}/{} has sha256 {a}, unlike its seal {sealed}",
            f.role, f.path
        )),
        Err(e) => report.add(format!("{}/{}: {e}", f.role, f.path)),
    }
    Some(sealed.clone())
}

#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[must_use]
pub fn one_segment(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains(['/', '\\', ':'])
}

fn is_path(s: &str) -> bool {
    s.split('/').all(one_segment)
}

#[cfg(test)]
mod tests;
