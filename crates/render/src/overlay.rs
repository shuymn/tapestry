#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use crate::SpriteBatch;
use crate::simple::{TEXT, text};

pub const OVERLAY_SPRITES: u32 = 1_024;

pub const OVERLAY_RUNS: u32 = 1;

const LEFT: f32 = 1000.0;
const TOP: f32 = 80.0;
const SCALE: f32 = 3.0;
const LINE: f32 = 28.0;

pub(crate) fn draw(lines: &[&str], out: &mut SpriteBatch) {
    out.open_reserve();
    for (i, line) in lines.iter().enumerate() {
        let y = TOP + i as f32 * LINE;
        text(out, LEFT, y, SCALE, TEXT, line.as_bytes());
    }
}
