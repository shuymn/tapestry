#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::ops::RangeInclusive;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Anchor {
    pub const ALL: [Self; 9] = [
        Self::TopLeft,
        Self::Top,
        Self::TopRight,
        Self::Left,
        Self::Center,
        Self::Right,
        Self::BottomLeft,
        Self::Bottom,
        Self::BottomRight,
    ];

    #[must_use]
    pub const fn halves(self) -> [u8; 2] {
        match self {
            Self::TopLeft => [0, 0],
            Self::Top => [1, 0],
            Self::TopRight => [2, 0],
            Self::Left => [0, 1],
            Self::Center => [1, 1],
            Self::Right => [2, 1],
            Self::BottomLeft => [0, 2],
            Self::Bottom => [1, 2],
            Self::BottomRight => [2, 2],
        }
    }

    pub(crate) fn fractions(self) -> [f32; 2] {
        self.halves().map(|h| f32::from(h) / 2.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    Playfield,
    Judge,
    Left,
    Right,
    Top,
    Bottom,
    Screen,
}

impl Region {
    pub const COUNT: usize = 7;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Playfield,
        Self::Judge,
        Self::Left,
        Self::Right,
        Self::Top,
        Self::Bottom,
        Self::Screen,
    ];

    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionDef {
    pub anchor: Anchor,
    pub optional: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Adjust {
    pub x: i32,
    pub y: i32,
    pub scale: u16,
    pub visible: bool,
}

impl Adjust {
    pub const IDENTITY: Self = Self {
        x: 0,
        y: 0,
        scale: 100,
        visible: true,
    };
}

pub const MAX_OFFSET: i32 = 4_320;
pub const SCALE_PCT: RangeInclusive<u16> = 50..=200;
pub const LANE_WIDTH_PCT: RangeInclusive<u16> = 50..=200;
pub const MAX_INSET: u16 = 1_200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LayoutError {
    #[error("{region:?}'s offset is beyond ±{MAX_OFFSET}")]
    Offset { region: Region },
    #[error("{region:?}'s scale is outside 50-200 %")]
    Scale { region: Region },
    #[error("the lane width is outside 50-200 %")]
    LaneWidth,
    #[error("the side inset is beyond {MAX_INSET}")]
    Inset,
    #[error("the screen region has no adjustment")]
    Screen,
    #[error("{region:?} is adjusted twice")]
    Duplicate { region: Region },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    adjust: [Adjust; 6],
    lane_width: u16,
    inset: u16,
}

impl Layout {
    pub const AUTHOR: Self = Self {
        adjust: [Adjust::IDENTITY; 6],
        lane_width: 100,
        inset: 0,
    };

    pub fn new(
        adjust: [(Region, Adjust); 6],
        lane_width: u16,
        inset: u16,
    ) -> Result<Self, LayoutError> {
        let mut layout = Self::AUTHOR;
        let mut seen = [false; 6];
        for (region, a) in adjust {
            let slot = seen.get_mut(region.index()).ok_or(LayoutError::Screen)?;
            if *slot {
                return Err(LayoutError::Duplicate { region });
            }
            *slot = true;
            layout.set(region, a)?;
        }
        layout.set_lane_width(lane_width)?;
        layout.set_inset(inset)?;
        Ok(layout)
    }

    pub fn set(&mut self, region: Region, a: Adjust) -> Result<(), LayoutError> {
        let slot = self
            .adjust
            .get_mut(region.index())
            .ok_or(LayoutError::Screen)?;
        if a.x.unsigned_abs() > MAX_OFFSET.unsigned_abs()
            || a.y.unsigned_abs() > MAX_OFFSET.unsigned_abs()
        {
            return Err(LayoutError::Offset { region });
        }
        if !SCALE_PCT.contains(&a.scale) {
            return Err(LayoutError::Scale { region });
        }
        *slot = a;
        Ok(())
    }

    pub fn set_lane_width(&mut self, pct: u16) -> Result<(), LayoutError> {
        if !LANE_WIDTH_PCT.contains(&pct) {
            return Err(LayoutError::LaneWidth);
        }
        self.lane_width = pct;
        Ok(())
    }

    pub fn set_inset(&mut self, px: u16) -> Result<(), LayoutError> {
        if px > MAX_INSET {
            return Err(LayoutError::Inset);
        }
        self.inset = px;
        Ok(())
    }

    pub fn reset(&mut self, region: Region) {
        if let Some(a) = self.adjust.get_mut(region.index()) {
            *a = Adjust::IDENTITY;
        }
        if region == Region::Playfield {
            self.lane_width = 100;
        }
    }

    #[must_use]
    pub fn get(&self, region: Region) -> Adjust {
        self.adjust
            .get(region.index())
            .copied()
            .unwrap_or(Adjust::IDENTITY)
    }

    #[must_use]
    pub fn lane_width(&self) -> u16 {
        self.lane_width
    }

    #[must_use]
    pub fn inset(&self) -> u16 {
        self.inset
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Controls {
    pub position: bool,
    pub scale: bool,
    pub lane_width: bool,
    pub hide: bool,
}
