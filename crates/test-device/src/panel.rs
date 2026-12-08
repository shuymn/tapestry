#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub slider: u8,
    pub x: i32,
    pub y: i32,
    pub percent: u8,
}

pub const CLIENT: [i32; 2] = [1920, 1080];

pub const TRAVEL_FROM: i32 = 212;
pub const TRAVEL: i32 = 176;

pub const TARGETS: [Target; 3] = [
    Target {
        slider: 17,
        x: 256,
        y: 606,
        percent: 25,
    },
    Target {
        slider: 18,
        x: 300,
        y: 657,
        percent: 50,
    },
    Target {
        slider: 19,
        x: 344,
        y: 709,
        percent: 75,
    },
];

pub const REF_75: [Target; 3] = [
    Target {
        slider: 17,
        x: 344,
        y: 606,
        percent: 75,
    },
    TARGETS[1],
    TARGETS[2],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_target_is_a_quarter_of_its_travel() {
        for t in TARGETS.into_iter().chain(REF_75) {
            let along = t.x - TRAVEL_FROM;
            assert_eq!(along * 4 % TRAVEL, 0, "{t:?}");
            assert_eq!(along * 100 / TRAVEL, i32::from(t.percent), "{t:?}");
            assert!((0..CLIENT[0]).contains(&t.x) && (0..CLIENT[1]).contains(&t.y));
        }
    }

    #[test]
    fn ref_75_moves_slider_17_alone() {
        let moved: Vec<_> = TARGETS
            .iter()
            .zip(&REF_75)
            .filter(|(t, r)| t != r)
            .collect();
        assert_eq!(moved.len(), 1, "{moved:?}");
        let (t, r) = moved[0];
        assert_eq!((t.slider, r.slider), (17, 17));
        assert_eq!((r.y, r.percent), (t.y, 75));
        assert_ne!(r.x, t.x);
    }
}
