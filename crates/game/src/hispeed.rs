#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::cmp::Ordering;

use replay::{CoverRecord, HiSpeedRatio, StartTuning, TuningCover, TuningMode, TuningReference};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Ratio {
    num: u64,
    den: u64,
}

impl Ratio {
    pub const MIN_HISPEED: Self = Self { num: 1, den: 100 };
    pub const MAX_HISPEED: Self = Self { num: 20, den: 1 };

    #[must_use]
    pub fn new(num: u64, den: u64) -> Option<Self> {
        Self::reduced(u128::from(num), u128::from(den)).ok()
    }

    #[must_use]
    pub const fn integer(n: u64) -> Self {
        Self { num: n, den: 1 }
    }

    #[must_use]
    pub const fn num(self) -> u64 {
        self.num
    }

    #[must_use]
    pub const fn den(self) -> u64 {
        self.den
    }

    #[must_use]
    pub fn round_half_up(self) -> u64 {
        let n = (2 * u128::from(self.num) + u128::from(self.den)) / (2 * u128::from(self.den));
        u64::try_from(n).unwrap_or(u64::MAX)
    }

    #[must_use]
    pub fn hundredths(self) -> Option<u32> {
        let n = u128::from(self.num) * 100;
        let d = u128::from(self.den);
        if n % d != 0 {
            return None;
        }
        u32::try_from(n / d).ok()
    }

    #[must_use]
    pub fn from_hundredths(n: u32) -> Self {
        Self::reduced(u128::from(n), 100).unwrap_or(Self::MIN_HISPEED)
    }

    fn reduced(num: u128, den: u128) -> Result<Self, Unrepresentable> {
        if den == 0 {
            return Err(Unrepresentable);
        }
        let g = gcd(num, den);
        let (num, den) = (num / g, den / g);
        Ok(Self {
            num: u64::try_from(num).map_err(|_| Unrepresentable)?,
            den: u64::try_from(den).map_err(|_| Unrepresentable)?,
        })
    }

    pub fn times(self, other: Self) -> Result<Self, Unrepresentable> {
        Self::reduced(
            u128::from(self.num) * u128::from(other.num),
            u128::from(self.den) * u128::from(other.den),
        )
    }

    #[must_use]
    pub fn clamp_hispeed(self) -> Self {
        self.clamp(Self::MIN_HISPEED, Self::MAX_HISPEED)
    }
}

impl Ord for Ratio {
    fn cmp(&self, other: &Self) -> Ordering {
        (u128::from(self.num) * u128::from(other.den))
            .cmp(&(u128::from(other.num) * u128::from(self.den)))
    }
}

impl PartialOrd for Ratio {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

const fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    if a == 0 { 1 } else { a }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("the exact value does not fit")]
pub struct Unrepresentable;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeedMode {
    Classic,
    #[default]
    Floating,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HiSpeedReference {
    #[default]
    Start,
    #[serde(rename = "max")]
    Maximum,
    Main,
    #[serde(rename = "min")]
    Minimum,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct References {
    pub start: Ratio,
    pub maximum: Ratio,
    pub main: Ratio,
    pub minimum: Ratio,
}

impl References {
    #[must_use]
    pub const fn all(bpm: Ratio) -> Self {
        Self {
            start: bpm,
            maximum: bpm,
            main: bpm,
            minimum: bpm,
        }
    }

    #[must_use]
    pub const fn get(&self, reference: HiSpeedReference) -> Ratio {
        match reference {
            HiSpeedReference::Start => self.start,
            HiSpeedReference::Maximum => self.maximum,
            HiSpeedReference::Main => self.main,
            HiSpeedReference::Minimum => self.minimum,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HiSpeedSettings {
    pub mode: SpeedMode,
    pub reference: HiSpeedReference,
    pub classic_hispeed_x100: u32,
    pub classic_step_x100: u32,
    pub floating_step_x100: u32,
    pub green_target: u32,
}

impl Default for HiSpeedSettings {
    fn default() -> Self {
        Self {
            mode: SpeedMode::Floating,
            reference: HiSpeedReference::Start,
            classic_hispeed_x100: 100,
            classic_step_x100: 25,
            floating_step_x100: 50,
            green_target: 300,
        }
    }
}

pub const GREEN_TARGETS: (u32, u32) = (*replay::GREEN_TARGET.start(), *replay::GREEN_TARGET.end());
pub const MAX_COVER: u16 = replay::MAX_COVER;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cover {
    pub amount: u16,
    pub on: bool,
}

impl Cover {
    #[must_use]
    pub const fn effective(self) -> u16 {
        if self.on { self.amount } else { 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverKind {
    Sudden,
    Lift,
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Covers {
    pub sudden: Cover,
    pub lift: Cover,
    pub hidden: Cover,
}

impl Covers {
    #[must_use]
    pub const fn get(&self, kind: CoverKind) -> Cover {
        match kind {
            CoverKind::Sudden => self.sudden,
            CoverKind::Lift => self.lift,
            CoverKind::Hidden => self.hidden,
        }
    }

    pub const fn get_mut(&mut self, kind: CoverKind) -> &mut Cover {
        match kind {
            CoverKind::Sudden => &mut self.sudden,
            CoverKind::Lift => &mut self.lift,
            CoverKind::Hidden => &mut self.hidden,
        }
    }

    fn field(&self) -> (u128, u128) {
        let left = |a: u16| u128::from(MAX_COVER.saturating_sub(a));
        (left(self.lift.effective()), left(self.sudden.effective()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum PlayOptionsError {
    #[error("play option `{setting}` is {value}, outside {expected}")]
    Invalid {
        setting: &'static str,
        value: u32,
        expected: &'static str,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayOptions {
    hispeed: HiSpeedSettings,
    covers: Covers,
}

impl PlayOptions {
    pub fn new(hispeed: HiSpeedSettings, covers: Covers) -> Result<Self, PlayOptionsError> {
        check_hispeed(&hispeed)?;
        check_covers(&covers)?;
        Ok(Self { hispeed, covers })
    }

    #[must_use]
    pub const fn hispeed(&self) -> HiSpeedSettings {
        self.hispeed
    }

    #[must_use]
    pub const fn covers(&self) -> Covers {
        self.covers
    }

    pub fn set_hispeed(&mut self, hispeed: HiSpeedSettings) -> Result<(), PlayOptionsError> {
        check_hispeed(&hispeed)?;
        self.hispeed = hispeed;
        Ok(())
    }

    pub fn set_covers(&mut self, covers: Covers) -> Result<(), PlayOptionsError> {
        check_covers(&covers)?;
        self.covers = covers;
        Ok(())
    }

    pub(crate) const fn parts_mut(&mut self) -> (&mut HiSpeedSettings, &mut Covers) {
        (&mut self.hispeed, &mut self.covers)
    }

    #[must_use]
    pub fn start_tuning(&self, hispeed: Option<Ratio>, target: Option<CoverKind>) -> StartTuning {
        let h = self.hispeed;
        let cover = |c: Cover| CoverRecord {
            amount: c.amount,
            on: c.on,
        };
        StartTuning {
            mode: match h.mode {
                SpeedMode::Classic => TuningMode::Classic,
                SpeedMode::Floating => TuningMode::Floating,
            },
            reference: match h.reference {
                HiSpeedReference::Start => TuningReference::Start,
                HiSpeedReference::Maximum => TuningReference::Maximum,
                HiSpeedReference::Main => TuningReference::Main,
                HiSpeedReference::Minimum => TuningReference::Minimum,
            },
            classic_hispeed_x100: h.classic_hispeed_x100,
            classic_step_x100: h.classic_step_x100,
            floating_step_x100: h.floating_step_x100,
            green_target: h.green_target,
            sudden: cover(self.covers.sudden),
            lift: cover(self.covers.lift),
            hidden: cover(self.covers.hidden),
            target: target.map(|k| match k {
                CoverKind::Sudden => TuningCover::Sudden,
                CoverKind::Lift => TuningCover::Lift,
                CoverKind::Hidden => TuningCover::Hidden,
            }),
            hispeed: hispeed.map(|r| HiSpeedRatio {
                num: r.num(),
                den: r.den(),
            }),
        }
    }
}

fn check(
    setting: &'static str,
    value: u32,
    ok: bool,
    expected: &'static str,
) -> Result<(), PlayOptionsError> {
    if ok {
        Ok(())
    } else {
        Err(PlayOptionsError::Invalid {
            setting,
            value,
            expected,
        })
    }
}

fn check_hispeed(h: &HiSpeedSettings) -> Result<(), PlayOptionsError> {
    check(
        "classic_hispeed_x100",
        h.classic_hispeed_x100,
        replay::CLASSIC_HISPEED_X100.contains(&h.classic_hispeed_x100),
        "1 to 2000",
    )?;
    check(
        "classic_step_x100",
        h.classic_step_x100,
        replay::CLASSIC_STEP_X100.contains(&h.classic_step_x100),
        "1 to 100",
    )?;
    check(
        "floating_step_x100",
        h.floating_step_x100,
        replay::FLOATING_STEP_X100.contains(&h.floating_step_x100)
            && h.floating_step_x100.is_multiple_of(5),
        "5 to 100 in steps of 5",
    )?;
    check(
        "green_target",
        h.green_target,
        replay::GREEN_TARGET.contains(&h.green_target),
        "1 to 6000",
    )
}

fn check_covers(c: &Covers) -> Result<(), PlayOptionsError> {
    for (setting, cover) in [("sudden", c.sudden), ("lift", c.lift), ("hidden", c.hidden)] {
        check(
            setting,
            u32::from(cover.amount),
            cover.amount <= MAX_COVER,
            "0 to 1000",
        )?;
    }
    Ok(())
}

pub fn solve(bpm: Ratio, green: u32, covers: &Covers) -> Result<Ratio, Unrepresentable> {
    let (lift, sudden) = covers.field();
    let num = 18 * lift * sudden * u128::from(bpm.den);
    let den = 125 * u128::from(bpm.num) * u128::from(green);
    if den == 0 {
        return Err(Unrepresentable);
    }
    clamped_hispeed(num, den)
}

fn clamped_hispeed(num: u128, den: u128) -> Result<Ratio, Unrepresentable> {
    if num >= 20 * den {
        return Ok(Ratio::MAX_HISPEED);
    }
    if num * 100 <= den {
        return Ok(Ratio::MIN_HISPEED);
    }
    Ratio::reduced(num, den)
}

pub fn step_hispeed(h: Ratio, hundredths: i64) -> Result<Ratio, Unrepresentable> {
    let (num, den) = (u128::from(h.num), u128::from(h.den));
    let by = u128::from(hundredths.unsigned_abs()) * den;
    let num = if hundredths >= 0 {
        if by >= (2000 * den).saturating_sub(100 * num) {
            return Ok(Ratio::MAX_HISPEED);
        }
        100 * num + by
    } else {
        if by >= (100 * num).saturating_sub(den) {
            return Ok(Ratio::MIN_HISPEED);
        }
        100 * num - by
    };
    clamped_hispeed(num, 100 * den)
}

pub fn duration_ms(bpm: Ratio, h: Ratio, covers: &Covers) -> Result<Ratio, Unrepresentable> {
    if bpm.num == 0 || h.num == 0 {
        return Err(Unrepresentable);
    }
    let (lift, sudden) = covers.field();
    if lift == 0 || sudden == 0 {
        return Ok(Ratio::integer(0));
    }
    cancelled(
        [6 * lift * sudden, u128::from(bpm.den), u128::from(h.den)],
        [25, u128::from(bpm.num), u128::from(h.num)],
    )
}

pub(crate) fn cancelled(
    mut nums: [u128; 3],
    mut dens: [u128; 3],
) -> Result<Ratio, Unrepresentable> {
    for n in &mut nums {
        for d in &mut dens {
            let g = gcd(*n, *d);
            *n /= g;
            *d /= g;
        }
    }
    let product = |f: [u128; 3]| {
        f.into_iter()
            .try_fold(1_u128, u128::checked_mul)
            .ok_or(Unrepresentable)
    };
    Ratio::reduced(product(nums)?, product(dens)?)
}

pub fn green(bpm: Ratio, h: Ratio, covers: &Covers) -> Result<Ratio, Unrepresentable> {
    duration_ms(bpm, h, covers)?.times(Ratio { num: 3, den: 5 })
}
