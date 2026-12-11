#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use skin_model::{Canvas, ClipId, Fit};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Projection {
    origin: [f32; 2],
    scale: f32,
    size: [f32; 2],
    target: [u32; 2],
}

impl Projection {
    #[must_use]
    pub fn new(canvas: &Canvas) -> Self {
        Self {
            origin: canvas.origin(),
            scale: canvas.scale(),
            size: canvas.size(),
            target: canvas.target().map(|v| v.max(1)),
        }
    }

    #[must_use]
    pub fn fixed(target: [u32; 2]) -> Self {
        Self::new(&Canvas::new(target, Fit::Fixed))
    }

    #[must_use]
    pub fn viewport(&self) -> [f32; 4] {
        let [x, y] = self.origin;
        let [w, h] = self.size;
        [x, y, w * self.scale, h * self.scale]
    }

    #[must_use]
    pub fn half(&self) -> [f32; 2] {
        self.size.map(|v| v / 2.0)
    }

    #[must_use]
    pub fn target(&self) -> [u32; 2] {
        self.target
    }

    #[must_use]
    pub fn scissor(&self, rect: [f32; 4]) -> Option<[u32; 4]> {
        let [l, t, w, h] = rect.map(f64::from);
        let [ox, oy] = self.origin.map(f64::from);
        let s = f64::from(self.scale);
        let [tw, th] = self.target;
        let edge = |o: f64, v: f64, max: u32| {
            let p = (o + v * s + 0.5).floor().clamp(0.0, f64::from(max));
            p as u32
        };
        let (x0, x1) = (edge(ox, l, tw), edge(ox, l + w, tw));
        let (y0, y1) = (edge(oy, t, th), edge(oy, t + h, th));
        (x0 < x1 && y0 < y1).then_some([x0, y0, x1 - x0, y1 - y0])
    }
}

pub const MAX_CLIPS: usize = 1 << 16;

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum ClipError {
    #[error("{count} clips, more than {MAX_CLIPS}")]
    TooMany { count: usize },
    #[error("clip {index} is not a finite rectangle")]
    Invalid { index: usize },
    #[error("clip {id} is past the table's {len} clips")]
    Unknown { id: u16, len: usize },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipTable {
    rects: Box<[[f32; 4]]>,
}

impl ClipTable {
    pub fn new(rects: Vec<[f32; 4]>) -> Result<Self, ClipError> {
        if rects.len() > MAX_CLIPS {
            return Err(ClipError::TooMany { count: rects.len() });
        }
        let bad = |&[l, t, w, h]: &[f32; 4]| {
            let finite = [l, t, w, h, l + w, t + h].iter().all(|v| v.is_finite());
            !finite || w < 0.0 || h < 0.0
        };
        if let Some(index) = rects.iter().position(bad) {
            return Err(ClipError::Invalid { index });
        }
        Ok(Self {
            rects: rects.into_boxed_slice(),
        })
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.rects.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    #[must_use]
    pub fn get(&self, id: ClipId) -> Option<[f32; 4]> {
        self.rects.get(usize::from(id.0)).copied()
    }

    pub fn check(&self, ids: impl IntoIterator<Item = ClipId>) -> Result<(), ClipError> {
        match ids.into_iter().find(|&id| self.get(id).is_none()) {
            Some(id) => Err(ClipError::Unknown {
                id: id.0,
                len: self.len(),
            }),
            None => Ok(()),
        }
    }

    pub(crate) fn project(&self, projection: &Projection, out: &mut [Option<[u32; 4]>]) {
        for (rect, scissor) in self.rects.iter().zip(out) {
            *scissor = projection.scissor(*rect);
        }
    }
}

#[cfg(test)]
mod tests {
    use skin_model::{Canvas, ClipId, Fit};

    use super::{ClipError, ClipTable, MAX_CLIPS, Projection};
    use crate::letterbox;

    #[test]
    fn the_fixed_projection_is_the_letterbox() {
        for target in [
            [1920, 1080],
            [960, 540],
            [1280, 1024],
            [2560, 1080],
            [1366, 768],
        ] {
            let p = Projection::fixed(target);
            assert_eq!(p.viewport(), letterbox(target[0], target[1]), "{target:?}");
            assert_eq!(p.half(), [960.0, 540.0]);
            assert_eq!(p.target(), target);
        }
    }

    #[test]
    fn an_adapted_canvas_fills_the_target() {
        let wide = Projection::new(&Canvas::new([2560, 1080], Fit::Adapt));
        assert_eq!(wide.viewport(), [0.0, 0.0, 2560.0, 1080.0]);
        assert_eq!(wide.half(), [1280.0, 540.0]);
        let tall = Projection::new(&Canvas::new([1920, 1200], Fit::Adapt));
        assert_eq!(tall.viewport(), [0.0, 0.0, 1920.0, 1200.0]);
        assert_eq!(tall.half(), [960.0, 600.0]);
    }

    #[test]
    fn scissors_round_each_edge_half_up_and_clamp() {
        let half = Projection::fixed([960, 540]);
        assert_eq!(
            half.scissor([101.0, 201.0, 200.0, 201.0]),
            Some([51, 101, 100, 100])
        );
        let boxed = Projection::fixed([1280, 1024]);
        assert_eq!(boxed.scissor([0.0, 0.0, 3.0, 3.0]), Some([0, 152, 2, 2]));
        assert_eq!(
            half.scissor([-100.0, 1000.0, 3000.0, 500.0]),
            Some([0, 500, 960, 40])
        );
        assert_eq!(half.scissor([10.0, 10.0, 0.5, 10.0]), None);
        assert_eq!(half.scissor([2000.0, 0.0, 10.0, 10.0]), None);
        assert_eq!(half.scissor([10.0, 10.0, 0.0, 0.0]), None);
    }

    #[test]
    fn a_table_keeps_finite_rectangles_and_checks_ids() {
        let table = ClipTable::new(vec![[0.0, 0.0, 10.0, 10.0], [5.0, 5.0, 0.0, 1.0]]).unwrap();
        assert_eq!(table.len(), 2);
        assert_eq!(table.get(ClipId(1)), Some([5.0, 5.0, 0.0, 1.0]));
        assert_eq!(table.get(ClipId(2)), None);
        assert_eq!(table.check([ClipId(0), ClipId(1)]), Ok(()));
        assert_eq!(
            table.check([ClipId(1), ClipId(7), ClipId(9)]),
            Err(ClipError::Unknown { id: 7, len: 2 })
        );
        assert_eq!(
            ClipTable::default().check([ClipId(0)]),
            Err(ClipError::Unknown { id: 0, len: 0 })
        );
        for (rects, index) in [
            (vec![[0.0, 0.0, 1.0, 1.0], [0.0, 0.0, -1.0, 1.0]], 1),
            (vec![[f32::NAN, 0.0, 1.0, 1.0]], 0),
            (vec![[0.0, 0.0, 1.0, f32::INFINITY]], 0),
            (vec![[f32::MAX, 0.0, f32::MAX, 1.0]], 0),
        ] {
            assert_eq!(ClipTable::new(rects), Err(ClipError::Invalid { index }));
        }
        assert_eq!(
            ClipTable::new(vec![[0.0; 4]; MAX_CLIPS + 1]),
            Err(ClipError::TooMany {
                count: MAX_CLIPS + 1
            })
        );
        assert_eq!(
            ClipTable::new(vec![[0.0; 4]; MAX_CLIPS]).unwrap().len(),
            MAX_CLIPS
        );
    }
}
