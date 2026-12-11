use bms_model::TimeUs;

use crate::{Blend, ChartText, ClipId, Filter, QuadBatch, Skin, UvTable};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Sampled,
    RegionHidden,
    HiddenOff,
    NoChoice,
    NoChartImage,
    NotSampled,
    GateNotSampled,
    TrimSuppressed,
    NoValue,
    SlideBeyond,
    PointerOutside,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElementObservation {
    pub element: u32,
    pub quad_start: u32,
    pub outcome: Outcome,
    pub value: Option<i64>,
    pub choice: Option<u32>,
    pub t: Option<TimeUs>,
    pub age: Option<TimeUs>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListedElement {
    pub observation: ElementObservation,
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum QuadSource {
    File {
        frame: u32,
        name: String,
        rect: [f32; 4],
        flip: [bool; 2],
    },
    Solid {
        frame: u32,
        color: [u8; 4],
    },
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListedQuad {
    pub element: Option<u32>,
    pub rect: [f32; 4],
    pub pivot: [f32; 2],
    pub angle: f32,
    pub color: [f32; 4],
    pub blend: Blend,
    pub clip: Option<u16>,
    pub clip_geometry: Option<[f32; 4]>,
    pub clip_rect: Option<[f32; 4]>,
    pub filter: Filter,
    pub layer: u16,
    pub source: QuadSource,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayList {
    pub element_count: u32,
    pub elements: Vec<ListedElement>,
    pub quads: Vec<ListedQuad>,
    pub quads_dropped: u32,
    pub observations_dropped: u32,
}

impl Skin {
    #[must_use]
    pub fn display_list(
        &self,
        batch: &QuadBatch,
        uvs: &UvTable,
        chart: &ChartText<'_>,
        clips: &dyn Fn(ClipId) -> Option<[f32; 4]>,
    ) -> DisplayList {
        let observations = batch.observations();
        let end = batch.observation_end();
        let mut quads = Vec::with_capacity(batch.quads().len());
        for run in batch.runs() {
            for i in run.start..run.end {
                let Some(q) = usize::try_from(i).ok().and_then(|i| batch.quads().get(i)) else {
                    continue;
                };
                let element = end.filter(|&e| i < e).and_then(|_| {
                    let at = observations.partition_point(|o| o.quad_start <= i);
                    at.checked_sub(1)
                        .and_then(|at| observations.get(at))
                        .map(|o| o.element)
                });
                quads.push(ListedQuad {
                    element,
                    rect: q.rect,
                    pivot: q.pivot,
                    angle: q.angle,
                    color: q.color,
                    blend: run.key.blend,
                    clip: run.key.clip.map(|c| c.0),
                    clip_geometry: run.key.clip.and_then(clips),
                    clip_rect: run.clip_rect.map(crate::ClipRect::rect),
                    filter: q.filter,
                    layer: q.layer,
                    source: if matches!(q.filter, crate::Filter::Bga | crate::Filter::BgaLayer) {
                        QuadSource::Other
                    } else {
                        self.quad_source(uvs, q.layer, q.uv)
                    },
                });
            }
        }
        DisplayList {
            element_count: u32::try_from(self.element_count()).unwrap_or(u32::MAX),
            elements: observations
                .iter()
                .map(|&observation| ListedElement {
                    observation,
                    text: self.element_text(observation.element, chart),
                })
                .collect(),
            quads,
            quads_dropped: batch.dropped(),
            observations_dropped: batch.observations_dropped(),
        }
    }

    fn quad_source(&self, uvs: &UvTable, layer: u16, uv: [f32; 4]) -> QuadSource {
        let [l, t, r, b] = uv;
        let (x, y) = (f32::midpoint(l, r), f32::midpoint(t, b));
        let found = uvs.frames().iter().enumerate().find(|(_, f)| {
            let [fl, ft, fr, fb] = f.uv;
            f.layer == layer && fl <= x && x <= fr && ft <= y && y <= fb
        });
        let Some((i, f)) = found else {
            return QuadSource::Other;
        };
        let Some(frame) = u32::try_from(i).ok() else {
            return QuadSource::Other;
        };
        match self.sheet().frame_source(frame) {
            Some(Cell::File { name, rect }) => {
                let [fl, ft, fr, fb] = f.uv;
                let [cx, cy, cw, ch] = rect.map(|v| v as f32);
                let across = |u: f32| cx + (u - fl) / (fr - fl) * cw;
                let down = |v: f32| cy + (v - ft) / (fb - ft) * ch;
                let (x0, x1, y0, y1) = (across(l), across(r), down(t), down(b));
                QuadSource::File {
                    frame,
                    name,
                    rect: [x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()],
                    flip: [x1 < x0, y1 < y0],
                }
            }
            Some(Cell::Solid(color)) => QuadSource::Solid { frame, color },
            None => QuadSource::Other,
        }
    }
}

pub(crate) enum Cell {
    File { name: String, rect: [u32; 4] },
    Solid([u8; 4]),
}
