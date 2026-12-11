use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use skin_beatoraja::lua::facts::ImportFacts;
use skin_beatoraja::lua::survey::{Choice, Probe, Survey, probe, survey_probe};
use skin_beatoraja::{Cancel, Header};
use skin_model::ScreenKind;

use super::catalogue::{Row, choice, rows};
use super::label::{self, Label};
use super::record::{Record, Records, SkinEntry};

pub const FACTS: &str = "--autoplay off --class normal --level 12";
pub const RESULT_FACTS: &str = "--result dense";

const FRAME_TIME: std::time::Duration = std::time::Duration::from_secs(3_600);

fn coordinates(row: Option<&Row>) -> (&'static str, Option<[usize; 2]>) {
    match row {
        None => ("default", None),
        Some(Row::Option { option, item }) => ("option", Some([*option, *item])),
        Some(Row::File { file, candidate }) => ("file", Some([*file, *candidate])),
    }
}

fn put(buf: &mut Vec<u8>, bytes: &[u8]) {
    buf.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    buf.extend_from_slice(bytes);
}

fn put_opt(buf: &mut Vec<u8>, s: Option<&str>) {
    match s {
        None => buf.push(0),
        Some(s) => {
            buf.push(1);
            put(buf, s.as_bytes());
        }
    }
}

fn put_num(buf: &mut Vec<u8>, n: i64) {
    buf.extend_from_slice(&n.to_le_bytes());
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skin {
    pub folder: String,
    pub entry: String,
}

impl Skin {
    pub fn at(root: &str, entry: &str) -> Self {
        let folder = std::fs::canonicalize(root)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| root.to_owned());
        Self {
            folder,
            entry: entry.to_owned(),
        }
    }

    fn put(&self, b: &mut Vec<u8>) {
        put(b, self.folder.as_bytes());
        put(b, self.entry.replace('\\', "/").as_bytes());
    }
}

pub fn digest(header: &Header, skin: &Skin) -> String {
    let mut b = Vec::new();
    put(&mut b, b"header");
    skin.put(&mut b);
    put(&mut b, format!("{:?}", header.kind).as_bytes());
    put_num(&mut b, i64::from(header.size[0]));
    put_num(&mut b, i64::from(header.size[1]));
    put_opt(&mut b, header.name.as_deref());
    put_opt(&mut b, header.author.as_deref());
    put_num(&mut b, header.options.len() as i64);
    for o in &header.options {
        put_opt(&mut b, o.name.as_deref());
        put_opt(&mut b, o.def.as_deref());
        put_num(&mut b, o.items.len() as i64);
        for i in &o.items {
            put_opt(&mut b, i.name.as_deref());
            put_num(&mut b, i64::from(i.op));
        }
    }
    put_num(&mut b, header.files.len() as i64);
    for f in &header.files {
        put_opt(&mut b, f.name.as_deref());
        put_opt(&mut b, f.path.as_deref());
        put_opt(&mut b, f.def.as_deref());
        put_num(&mut b, f.candidates.len() as i64);
        for c in &f.candidates {
            put(&mut b, c.as_bytes());
        }
    }
    put_num(&mut b, header.offsets.len() as i64);
    for o in &header.offsets {
        put_opt(&mut b, o.name.as_deref());
        put_num(&mut b, i64::from(o.id));
        for flag in [o.x, o.y, o.w, o.h, o.r, o.a] {
            b.push(u8::from(flag));
        }
    }
    hex(&Sha256::digest(&b))
}

fn refusal_digest(outcome: &str, skin: &Skin) -> String {
    let mut b = Vec::new();
    put(&mut b, b"refused");
    skin.put(&mut b);
    put(&mut b, outcome.as_bytes());
    hex(&Sha256::digest(&b))
}

pub trait Source {
    fn probe(&mut self, skin: usize) -> Result<Probe, Box<Survey>>;
    fn survey(&mut self, probe: &mut Probe, facts: &ImportFacts, choice: &Choice) -> Survey;
}

pub struct Disk(pub Vec<(String, String)>);

impl Source for Disk {
    fn probe(&mut self, skin: usize) -> Result<Probe, Box<Survey>> {
        let Some((root, entry)) = self.0.get(skin) else {
            return Err(Box::new(panicked()));
        };
        let p = probe(&PathBuf::from(root), entry, &Cancel::new());
        match p.refused() {
            Some(refused) => Err(Box::new(refused)),
            None => Ok(p),
        }
    }

    fn survey(&mut self, probe: &mut Probe, facts: &ImportFacts, choice: &Choice) -> Survey {
        survey_probe(
            probe,
            facts,
            &Cancel::new(),
            false,
            choice,
            skin_beatoraja::lua::runtime::FrameBudget::Wall(FRAME_TIME),
        )
    }
}

fn panicked() -> Survey {
    Survey {
        outcome: "panic".to_owned(),
        ..Survey::default()
    }
}

fn attempt(
    src: &mut dyn Source,
    index: usize,
    skin: &Skin,
    facts: &ImportFacts,
    choice: &Choice,
) -> (Option<String>, Survey) {
    let mut p = match catch_unwind(AssertUnwindSafe(|| src.probe(index))) {
        Ok(Ok(p)) => p,
        Ok(Err(refused)) => return (None, *refused),
        Err(_) => return (None, panicked()),
    };
    let d = p.header().map(|h| digest(h, skin));
    let s = catch_unwind(AssertUnwindSafe(|| src.survey(&mut p, facts, choice)))
        .unwrap_or_else(|_| panicked());
    (d, s)
}

fn other_header(digest: &str, a: &(Option<String>, Survey)) -> bool {
    match a.0.as_deref() {
        Some(d) => d != digest,
        None => !a.1.timed_out,
    }
}

fn settle(
    digest: &str,
    a: (Option<String>, Survey),
    b: (Option<String>, Survey),
) -> (Survey, Vec<Label>) {
    if other_header(digest, &a) || other_header(digest, &b) {
        return undecided("unstable", &a.1, &b.1);
    }
    match (a.1.timed_out, b.1.timed_out) {
        (true, true) => undecided("inconclusive", &a.1, &b.1),
        (true, false) => (b.1, Vec::new()),
        (false, true) => (a.1, Vec::new()),
        (false, false) if a.1.outcome == b.1.outcome => (a.1, Vec::new()),
        (false, false) => undecided("unstable", &a.1, &b.1),
    }
}

fn undecided(outcome: &str, a: &Survey, b: &Survey) -> (Survey, Vec<Label>) {
    (
        Survey {
            outcome: outcome.to_owned(),
            kind: a.kind,
            ..Survey::default()
        },
        vec![label::outcome(a), label::outcome(b)],
    )
}

fn facts_for(kind: ScreenKind) -> (ImportFacts, Choice) {
    let mut line = FACTS.to_owned();
    if kind == ScreenKind::Result {
        line.push(' ');
        line.push_str(RESULT_FACTS);
    }
    let args: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
    match super::facts(&args) {
        Some((facts, choice, _, _)) => (facts, choice),
        None => unreachable!("the walk's own facts parse"),
    }
}

fn header_of(src: &mut dyn Source, skin: usize) -> Result<Probe, Box<(Survey, Vec<Label>)>> {
    let mut read = || match catch_unwind(AssertUnwindSafe(|| src.probe(skin))) {
        Ok(r) => r,
        Err(_) => Err(Box::new(panicked())),
    };
    let refused = match read() {
        Ok(p) => return Ok(p),
        Err(refused) if refused.timed_out => refused,
        Err(refused) => return Err(Box::new((*refused, Vec::new()))),
    };
    match read() {
        Ok(p) => Ok(p),
        Err(again) if again.timed_out => Err(Box::new((
            Survey {
                outcome: "inconclusive".to_owned(),
                ..Survey::default()
            },
            vec![label::outcome(&refused), label::outcome(&again)],
        ))),
        Err(again) => Err(Box::new((*again, Vec::new()))),
    }
}

pub fn walk(src: &mut dyn Source, skins: &[Skin], build: &str) -> (Records, String) {
    let start = std::time::Instant::now();
    let mut records = Records::new(FACTS, RESULT_FACTS, build);
    let mut summary = String::new();
    let (mut walked, mut imported_total) = (0, 0);
    for (skin, named) in skins.iter().enumerate() {
        let mut list = Vec::new();
        let read = header_of(src, skin).and_then(|p| match p.header().cloned() {
            Some(h) => Ok((p, h)),
            None => Err(Box::new((panicked(), Vec::new()))),
        });
        let (digest, kind) = match read {
            Err(refused) => {
                let (s, attempts) = *refused;
                let d = refusal_digest(&s.outcome, named);
                list.push(Record::of(skin, 0, coordinates(None), &s, attempts));
                (d, None)
            }
            Ok((mut p, header)) => {
                let d = digest(&header, named);
                let (facts, base) = facts_for(header.kind);
                let all = rows(&header);
                let configurations = std::iter::once(None)
                    .chain(all.iter().map(Some))
                    .enumerate();
                for (k, row) in configurations {
                    let choice = match row {
                        None => Some(base.clone()),
                        Some(r) => choice(&header, r).map(|c| Choice {
                            result: base.result.clone(),
                            ..c
                        }),
                    };
                    let Some(choice) = choice else {
                        let s = Survey {
                            outcome: "unselectable".to_owned(),
                            kind: Some(header.kind),
                            ..Survey::default()
                        };
                        list.push(Record::of(skin, k, coordinates(row), &s, Vec::new()));
                        continue;
                    };
                    let first = (
                        Some(d.clone()),
                        catch_unwind(AssertUnwindSafe(|| src.survey(&mut p, &facts, &choice)))
                            .unwrap_or_else(|_| panicked()),
                    );
                    let (s, attempts) = if first.1.outcome == "imported" && !first.1.timed_out {
                        (first.1, Vec::new())
                    } else {
                        let second = attempt(src, skin, named, &facts, &choice);
                        settle(&d, first, second)
                    };
                    list.push(Record::of(skin, k, coordinates(row), &s, attempts));
                }
                (d, Some(header.kind))
            }
        };
        let count = |o: &str| list.iter().filter(|r| r.outcome == o).count();
        let imported = count("imported");
        let kind_label = label::kind(kind);
        let _ = writeln!(
            summary,
            "skin {skin}: {kind_label}, configurations {}, imported {imported}, \
             unselectable {}, inconclusive {}, unstable {}",
            list.len(),
            count("unselectable"),
            count("inconclusive"),
            count("unstable")
        );
        for r in list.iter().filter(|r| r.outcome != "imported") {
            let _ = writeln!(
                summary,
                "  configuration {} ({}): {}",
                r.configuration,
                r.toggle_label(),
                r.outcome
            );
        }
        walked += list.len();
        imported_total += imported;
        records.push_skin(
            SkinEntry {
                index: skin,
                digest,
                kind: kind_label,
                configurations: list.len(),
            },
            list,
        );
    }
    let _ = writeln!(
        summary,
        "walked {walked} configurations over {} skins, {imported_total} imported, {:.0} s",
        skins.len(),
        start.elapsed().as_secs_f64()
    );
    (records, summary)
}
