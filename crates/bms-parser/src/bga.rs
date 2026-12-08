use std::collections::BTreeMap;

use bms_model::{BgaEvent, BgaImage, BgaImageId, ChartBga, PoorSequence, Speed, TimelineId};

use crate::Limits;
use crate::parse::{ObjectKind, RawObject, Source};
use crate::timing::{self, Tail};

pub fn read(source: &Source, limits: &Limits, speed: Speed) -> Option<ChartBga> {
    if source.bmp.is_empty()
        && source.bga_base.is_empty()
        && source.bga_layer.is_empty()
        && source.poor.is_empty()
    {
        return None;
    }
    let mut ids = BTreeMap::new();
    let images = source
        .bmp
        .iter()
        .zip(0_u16..)
        .map(|((&id, name), index)| {
            ids.insert(id, BgaImageId(index));
            BgaImage {
                id,
                name: name.clone(),
            }
        })
        .collect();
    let image = |id: u16| ids.get(&id).copied();

    let first_base = source.objects.len();
    let first_layer = first_base + source.bga_base.len();
    let first_poor = first_layer + source.bga_layer.len();
    let mut objects = Vec::with_capacity(first_poor + source.poor.len());
    objects.extend_from_slice(&source.objects);
    objects.extend_from_slice(&source.bga_base);
    objects.extend_from_slice(&source.bga_layer);
    let poor: Vec<_> = source.poor.iter().collect();
    objects.extend(poor.iter().map(|&(&measure, _)| RawObject {
        measure,
        index: 0,
        count: 1,
        kind: ObjectKind::Bgm(0),
        line: 0,
    }));
    let both = Source {
        bpm: source.bpm.clone(),
        bpm_defs: source.bpm_defs.clone(),
        stop_defs: source.stop_defs.clone(),
        measure_lengths: source.measure_lengths.clone(),
        objects,
        ..Source::default()
    };
    let timed = timing::compute_with(&both, limits, speed, Tail::Dropped, &mut Vec::new()).ok()?;
    drop(both);

    let (mut base, mut layer, mut sequences) = (Vec::new(), Vec::new(), Vec::new());
    let push =
        |events: &mut Vec<(BgaEvent, TimelineId)>, event: BgaEvent, row: TimelineId| match events
            .last_mut()
        {
            Some(last) if last.1 == row => *last = (event, row),
            _ => events.push((event, row)),
        };
    for o in &timed.objects {
        let ObjectKind::Bgm(id) = o.kind else {
            continue;
        };
        if o.seq >= first_poor {
            let Some(&(_, frames)) = poor.get(o.seq - first_poor) else {
                continue;
            };
            sequences.push(PoorSequence {
                time: o.real,
                frames: frames.iter().map(|frame| frame.and_then(image)).collect(),
            });
        } else if o.seq >= first_base {
            let event = BgaEvent {
                time: o.real,
                image: image(id),
            };
            let events = if o.seq >= first_layer {
                &mut layer
            } else {
                &mut base
            };
            push(events, event, o.id);
        }
    }
    let strip = |events: Vec<(BgaEvent, TimelineId)>| events.into_iter().map(|e| e.0).collect();
    let bga = ChartBga::new(images, strip(base), strip(layer), sequences);
    debug_assert!(
        bga.is_ok(),
        "the loader built an invalid BGA structure: {bga:?}"
    );
    bga.ok()
}
