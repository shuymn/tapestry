#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Speed(u8);

impl Default for Speed {
    fn default() -> Self {
        Self::NORMAL
    }
}

impl Speed {
    pub const NORMAL: Self = Self(20);
    pub const SLOWEST: Self = Self(10);
    pub const FASTEST: Self = Self(30);

    #[must_use]
    pub fn from_twentieths(k: u32) -> Option<Self> {
        u8::try_from(k)
            .ok()
            .filter(|k| (Self::SLOWEST.0..=Self::FASTEST.0).contains(k))
            .map(Self)
    }

    pub fn ladder() -> impl Iterator<Item = Self> {
        (Self::SLOWEST.0..=Self::FASTEST.0).map(Self)
    }

    #[must_use]
    pub fn twentieths(self) -> u32 {
        u32::from(self.0)
    }

    #[must_use]
    pub fn ratio(self) -> (u32, u32) {
        let k = u32::from(self.0);
        let g = gcd(k, 20);
        (k / g, 20 / g)
    }

    #[must_use]
    pub fn stretch(self, n: u64) -> u64 {
        let n = u128::from(n) * 20 / u128::from(self.0);
        u64::try_from(n).unwrap_or(u64::MAX)
    }
}

const fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

#[cfg(test)]
mod tests {
    use super::Speed;

    #[test]
    fn the_ladder_is_k_over_20_from_10_to_30() {
        let ks: Vec<u32> = Speed::ladder().map(Speed::twentieths).collect();
        assert_eq!(ks, (10..=30).collect::<Vec<_>>());
        assert_eq!(Speed::from_twentieths(9), None);
        assert_eq!(Speed::from_twentieths(31), None);
        assert_eq!(Speed::from_twentieths(276), None);
        assert_eq!(Speed::from_twentieths(20), Some(Speed::NORMAL));
        assert_eq!(Speed::default(), Speed::NORMAL);
    }

    #[test]
    fn ratio_is_in_lowest_terms_and_stretch_floors() {
        let at = |k| Speed::from_twentieths(k).unwrap();
        assert_eq!(at(10).ratio(), (1, 2));
        assert_eq!(at(13).ratio(), (13, 20));
        assert_eq!(at(29).ratio(), (29, 20));
        assert_eq!(Speed::NORMAL.ratio(), (1, 1));
        assert_eq!(at(13).stretch(1_089), 1_675);
        assert_eq!(at(30).stretch(u64::MAX), u64::MAX / 3 * 2);
        assert_eq!(at(10).stretch(u64::MAX), u64::MAX);
    }
}
