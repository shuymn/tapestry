use bms_model::{PreviewInputs, PreviewTimeline, Speed, TimelineId};

use crate::Limits;
use crate::parse::{ObjectKind, Source};
use crate::timing::{self, Tail};

pub fn inputs(source: &Source, limits: &Limits) -> Option<PreviewInputs> {
    let scrolls: Vec<_> = source
        .scrolls
        .iter()
        .filter(|o| matches!(o.kind, ObjectKind::Bgm(id) if source.scroll_defs.contains_key(&id)))
        .cloned()
        .collect();
    let bar = source
        .written_bar
        .filter(|b| b.measure > timing::last_measure(source));
    if source.shown.is_empty() && scrolls.is_empty() && bar.is_none() && !timing::has_tail(source) {
        return Some(PreviewInputs::default());
    }
    let first_shown = source.objects.len();
    let first_scroll = first_shown + source.shown.len();
    let first_bar = first_scroll + scrolls.len();
    let mut objects = Vec::with_capacity(first_bar + 1);
    objects.extend_from_slice(&source.objects);
    objects.extend_from_slice(&source.shown);
    objects.extend(scrolls);
    objects.extend(bar);
    let both = Source {
        bpm: source.bpm.clone(),
        bpm_defs: source.bpm_defs.clone(),
        stop_defs: source.stop_defs.clone(),
        measure_lengths: source.measure_lengths.clone(),
        objects,
        ..Source::default()
    };
    let timed =
        timing::compute_with(&both, limits, Speed::NORMAL, Tail::Kept, &mut Vec::new()).ok()?;
    let mut inputs = PreviewInputs::default();
    let mut scroll: Vec<(TimelineId, i128)> = Vec::new();
    for o in &timed.objects {
        if o.seq >= first_bar {
            continue;
        } else if o.seq >= first_scroll {
            let ObjectKind::Bgm(id) = o.kind else {
                continue;
            };
            let Some(&factor) = source.scroll_defs.get(&id) else {
                continue;
            };
            match scroll.last_mut() {
                Some(last) if last.0 == o.id => last.1 = factor,
                _ => scroll.push((o.id, factor)),
            }
        } else if o.seq >= first_shown {
            inputs.last_shown = inputs.last_shown.max(Some(o.time));
        }
    }
    inputs.timeline = Some(PreviewTimeline {
        points: timed.rows,
        stops: timed.stops,
        scroll,
        initial: timed.initial_tempo,
    });
    Some(inputs)
}
