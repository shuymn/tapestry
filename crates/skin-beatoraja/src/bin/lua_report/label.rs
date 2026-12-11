use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use skin_beatoraja::lua::facts::FactRead;
use skin_beatoraja::lua::survey::{RuntimeFrame, RuntimeNoteRecord, Survey};
use skin_model::ScreenKind;

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Label(String);

impl Label {
    pub fn fixed(s: &'static str) -> Self {
        Self(s.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl PartialEq<&str> for Label {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

pub fn outcome(s: &Survey) -> Label {
    Label(s.outcome.clone())
}

pub fn kind(k: Option<ScreenKind>) -> Label {
    Label(k.map_or_else(|| "none".to_owned(), |k| format!("{k:?}")))
}

pub fn callables(s: &Survey) -> BTreeMap<Label, u32> {
    s.callables
        .iter()
        .map(|((f, k), n)| (Label(format!("{f} {k}")), *n))
        .collect()
}

pub fn callbacks(s: &Survey) -> BTreeMap<Label, u32> {
    keys(&s.outcomes)
}

pub fn notes(s: &Survey) -> BTreeMap<Label, u32> {
    keys(&s.notes)
}

pub fn facts(s: &Survey) -> BTreeMap<Label, u32> {
    keys(&s.facts)
}

pub fn read(r: &FactRead) -> Label {
    Label(format!("{:?} = {:?}", r.fact, r.value))
}

pub fn effects(s: &Survey) -> Label {
    Label(s.effects.clone())
}

pub fn timers(by: &BTreeMap<String, usize>) -> BTreeMap<Label, usize> {
    keys(by)
}

pub fn gauge(segments: u16, motion: &str) -> Label {
    Label(format!("segments {segments} motion {motion}"))
}

pub fn atlas(a: &str) -> Label {
    Label(a.to_owned())
}

pub fn status(rt: &RuntimeFrame) -> BTreeMap<Label, u32> {
    keys(&rt.status)
}

pub fn runtime_what(n: &RuntimeNoteRecord) -> Label {
    Label(n.what.to_owned())
}

pub fn stops(rt: &RuntimeFrame) -> Vec<Label> {
    rt.stops.iter().map(|s| Label((*s).to_owned())).collect()
}

pub fn stopped(rt: &RuntimeFrame) -> Option<Label> {
    rt.stopped.clone().map(Label)
}

fn keys<V: Copy>(m: &BTreeMap<String, V>) -> BTreeMap<Label, V> {
    m.iter().map(|(k, v)| (Label(k.clone()), *v)).collect()
}
