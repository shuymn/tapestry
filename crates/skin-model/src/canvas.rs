#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Adapt,
    Fixed,
}

pub const MAX_CANVAS: [u32; 2] = [4_320, 3_840];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Canvas {
    size: [f32; 2],
    scale: f32,
    origin: [f32; 2],
    fit: Fit,
    target: [u32; 2],
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "canvas values are below 2^33; rounding to f32 is the intent"
)]
pub(crate) fn f32_of(v: f64) -> f32 {
    v as f32
}

impl Canvas {
    #[must_use]
    pub fn new(target: [u32; 2], fit: Fit) -> Self {
        let [tw, th] = target.map(|v| v.max(1));
        let (w, h) = (f64::from(tw), f64::from(th));
        let (size, scale, origin) = match fit {
            Fit::Fixed => {
                // The pillarbox and letterbox of the 1920×1080 layout, in
                // `f32` as the renderer computes it.
                let (w, h) = (tw as f32, th as f32);
                let s = (w / 1_920.0).min(h / 1_080.0);
                let origin = [(w - 1_920.0 * s) / 2.0, (h - 1_080.0 * s) / 2.0];
                ([1_920.0, 1_080.0], s, origin)
            }
            Fit::Adapt if u64::from(tw) * 9 >= u64::from(th) * 16 => {
                let s = h / 1_080.0;
                if u64::from(tw) > 4 * u64::from(th) {
                    let cw = f64::from(MAX_CANVAS[0]);
                    let x = (w - cw * s) / 2.0;
                    ([f32_of(cw), 1_080.0], f32_of(s), [f32_of(x), 0.0])
                } else {
                    ([f32_of(1_080.0 * w / h), 1_080.0], f32_of(s), [0.0, 0.0])
                }
            }
            Fit::Adapt => {
                let s = w / 1_920.0;
                if u64::from(th) > 2 * u64::from(tw) {
                    let ch = f64::from(MAX_CANVAS[1]);
                    let y = (h - ch * s) / 2.0;
                    ([1_920.0, f32_of(ch)], f32_of(s), [0.0, f32_of(y)])
                } else {
                    ([1_920.0, f32_of(1_920.0 * h / w)], f32_of(s), [0.0, 0.0])
                }
            }
        };
        Self {
            size,
            scale,
            origin,
            fit,
            target,
        }
    }

    #[must_use]
    pub fn size(&self) -> [f32; 2] {
        self.size
    }

    #[must_use]
    pub fn scale(&self) -> f32 {
        self.scale
    }

    #[must_use]
    pub fn origin(&self) -> [f32; 2] {
        self.origin
    }

    #[must_use]
    pub fn fit(&self) -> Fit {
        self.fit
    }

    #[must_use]
    pub fn target(&self) -> [u32; 2] {
        self.target
    }
}
