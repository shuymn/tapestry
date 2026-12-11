//! The play loader sets `note` and keeps looking, so a later play object of the
//! same id overrides it (`JsonPlaySkinObjectLoader.java:37-181`): `note` is
//! looked up last. The selection loader looks up the common objects, the gauge
//! among them, then its `songlist` (`JsonSelectSkinObjectLoader.java:30-37`):
//! the play loader's own objects are never looked up there.

use std::collections::HashMap;

use skin_model::ScreenKind;

use super::report::Object;
use crate::error::ImportError;
use crate::resolve::{ARRAYS, Definition, RECORDS, Tables};

const COMMON: usize = 14;
const SONG_LIST: usize = 21;

const ORDER: [(&str, Object); 22] = [
    ("image", Object::Image),
    ("imageset", Object::ImageSet),
    ("value", Object::Value),
    ("floatvalue", Object::FloatValue),
    ("text", Object::Text),
    ("slider", Object::Slider),
    ("graph", Object::Graph),
    ("gaugegraph", Object::GaugeGraph),
    ("judgegraph", Object::JudgeGraph),
    ("bpmgraph", Object::BpmGraph),
    ("hiterrorvisualizer", Object::HitErrorVisualizer),
    ("timingvisualizer", Object::TimingVisualizer),
    ("timingdistributiongraph", Object::TimingDistribution),
    ("gauge", Object::Gauge),
    ("hiddenCover", Object::HiddenCover),
    ("liftCover", Object::LiftCover),
    ("practice", Object::Practice),
    ("bga", Object::Bga),
    ("judge", Object::Judge),
    ("pmchara", Object::PmChara),
    ("note", Object::Note),
    ("songlist", Object::SongList),
];

fn looked_up(kind: ScreenKind, slot: usize) -> bool {
    match kind {
        ScreenKind::Selection => slot < COMMON || slot == SONG_LIST,
        // The result and decision loaders add no object of their own
        // (`JsonResultSkinObjectLoader.java`,
        // `JsonDecideSkinObjectLoader.java`).
        ScreenKind::Result | ScreenKind::Decision => slot < COMMON,
        ScreenKind::Play => slot < SONG_LIST,
    }
}

pub(crate) fn records<'t>(tables: &'t Tables, name: &str) -> &'t [u32] {
    if let Some(i) = ARRAYS.iter().position(|a| *a == name) {
        return tables.arrays.get(i).map_or(&[], Vec::as_slice);
    }
    if let Some(i) = RECORDS.iter().position(|r| *r == name) {
        return tables
            .records
            .get(i)
            .and_then(Option::as_ref)
            .map_or(&[], std::slice::from_ref);
    }
    &[]
}

pub(crate) fn id_of(def: &mut Definition, rec: u32) -> Result<Option<String>, ImportError> {
    match def.fields(rec, ["id"]) {
        [Some(f)] => def.string(f, "id"),
        _ => Ok(None),
    }
}

pub(crate) fn index(
    def: &mut Definition,
    recs: &[u32],
    last: bool,
) -> Result<HashMap<String, u32>, ImportError> {
    let mut map = HashMap::with_capacity(recs.len());
    for &rec in recs {
        if let Some(id) = id_of(def, rec)? {
            if last {
                map.insert(id, rec);
            } else {
                map.entry(id).or_insert(rec);
            }
        }
    }
    Ok(map)
}

#[derive(Debug, Default)]
pub(crate) struct Objects {
    maps: [Option<HashMap<String, u32>>; ORDER.len()],
}

impl Objects {
    pub(crate) fn lookup(
        &mut self,
        def: &mut Definition,
        tables: &Tables,
        id: &str,
        kind: ScreenKind,
    ) -> Result<Option<(Object, u32)>, ImportError> {
        for (i, (slot, &(name, object))) in self.maps.iter_mut().zip(&ORDER).enumerate() {
            if !looked_up(kind, i) {
                continue;
            }
            if slot.is_none() {
                *slot = Some(index(def, records(tables, name), false)?);
            }
            if let Some(&rec) = slot.as_ref().and_then(|m| m.get(id)) {
                return Ok(Some((object, rec)));
            }
        }
        Ok(None)
    }

    pub(crate) fn holds(
        &mut self,
        def: &mut Definition,
        tables: &Tables,
        id: &str,
        object: Object,
    ) -> bool {
        let Some((slot, &(name, _))) = ORDER.iter().enumerate().find(|(_, (_, o))| *o == object)
        else {
            return false;
        };
        let Some(map) = self.maps.get_mut(slot) else {
            return false;
        };
        if map.is_none() {
            match index(def, records(tables, name), false) {
                Ok(m) => *map = Some(m),
                Err(_) => {
                    return records(tables, name)
                        .iter()
                        .any(|&rec| matches!(id_of(def, rec), Ok(Some(s)) if s == id));
                }
            }
        }
        map.as_ref().is_some_and(|m| m.contains_key(id))
    }

    pub(crate) fn held_after(
        &mut self,
        def: &mut Definition,
        tables: &Tables,
        id: &str,
        kind: ScreenKind,
        first: Object,
    ) -> bool {
        let Some(start) = ORDER.iter().position(|&(_, o)| o == first) else {
            return false;
        };
        ORDER
            .iter()
            .enumerate()
            .skip(start + 1)
            .filter(|&(slot, _)| looked_up(kind, slot))
            .any(|(_, &(_, object))| self.holds(def, tables, id, object))
    }
}

pub(crate) fn table_name(object: Object) -> Option<&'static str> {
    ORDER
        .iter()
        .find(|&&(_, o)| o == object)
        .map(|&(name, _)| name)
}
