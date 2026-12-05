//! The play readouts' exact projections (design.md "Play readouts"): from
//! one [`PresentationSnapshot`] and the tempos, the source projections an
//! imported skin reads (the hi-speed `Hs = H / (1 − l)`, the current
//! duration and the eight duration variants) and the native block of the
//! player's own HUD (the active `H`, the current duration and the target).
//!
//! With `H = hn/hd`, the effective LIFT `l` and SUDDEN+ `c` in ‰ and a
//! playback tempo `B = bn/bd`, a duration is the exact ratio
//! `6·(1000 − c)(1000 − l)·bd·hd / (25·bn·hn)` ms. A value whose rounding
//! passes [`READOUT_MAX`] is unavailable, never malformed; nothing here is
//! floating point and nothing allocates.

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::Speed;

use crate::adjustment::{PresentationSnapshot, playback};

use crate::hispeed::{
    self, Covers, HiSpeedReference, MAX_COVER, Ratio, References, SpeedMode, cancelled,
};

/// The largest readout value, `i32::MAX − 1`, equal to the skin model's.
pub const READOUT_MAX: i32 = i32::MAX - 1;

const MAX: u128 = READOUT_MAX.unsigned_abs() as u128;

/// One frame's projections; `None` is unavailable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Projection {
    /// The active multiplier `H`, the lanes' gain.
    pub gain: Option<Ratio>,
    /// The playback tempo at the display head in floored hundredths of a
    /// BPM, at most [`READOUT_MAX`].
    pub bpm_current_x100: Option<u32>,
    /// The source hi-speed `⌊100·Hs⌋`, never clamped to 20; available
    /// while a field is left above the lift.
    pub hispeed_x100: Option<u32>,
    /// The source current duration with the effective covers, ms.
    pub duration: Option<Ratio>,
    /// The duration variants, index `2t + k`: `t` the current, MAIN,
    /// minimum and maximum tempo, `k` the configured lane cover (counted
    /// while it is off), then none; each with the effective lift.
    pub variants: [Option<Ratio>; 8],
    /// The native current duration `T`, ms: 0 where no field is left.
    pub native_duration: Option<Ratio>,
    /// The target green number, in Floating only.
    pub target_green: Option<u32>,
    /// Whether Floating is the mode.
    pub floating: bool,
}

/// The projections of `snapshot` at the chart's original tempo `current`
/// at the display head and its original `references`, each played at
/// `speed` (applied once here).
#[must_use]
pub fn project(
    snapshot: &PresentationSnapshot,
    current: Option<Ratio>,
    references: Option<References>,
    speed: Speed,
) -> Projection {
    project_tempos(
        snapshot,
        [
            current,
            references.map(|r| r.main),
            references.map(|r| r.minimum),
            references.map(|r| r.maximum),
        ],
        speed,
    )
}

/// The original tempos a loading frame knows of the chosen chart, from its
/// library entry (design.md "Rendering and Skins", the loading frame's
/// speed readouts): its summary's initial, lowest and highest tempo, and
/// its exact MAIN where the entry gives the one the attempt's preparation
/// solves from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChosenTempos {
    /// The initial tempo, the START reference.
    pub start: Ratio,
    /// The lowest tempo, the MIN reference.
    pub minimum: Ratio,
    /// The highest tempo, the MAX reference.
    pub maximum: Ratio,
    /// The MAIN reference; `None` where it is unknown (a practice Start's,
    /// which its section weighs) or has no exact ratio.
    pub main: Option<Ratio>,
}

impl ChosenTempos {
    /// The tempos of `meta` and the MAIN tempo `main` as exact ratios;
    /// `None` when any of `meta`'s has none, as an attempt's references are
    /// unavailable as a whole, and MAIN alone unknown without `main` or its
    /// exact ratio.
    #[must_use]
    pub fn of(meta: &bms_model::TempoMeta, main: Option<bms_model::Tempo>) -> Option<Self> {
        let exact = |t: bms_model::Tempo| t.ratio().and_then(|(n, d)| Ratio::new(n, d));
        Some(Self {
            start: exact(meta.initial)?,
            minimum: exact(meta.min)?,
            maximum: exact(meta.max)?,
            main: main.and_then(exact),
        })
    }
}

/// The projections of a loading frame (design.md "Rendering and Skins",
/// the loading frame's speed readouts): `snapshot`'s covers and target
/// with the `H` the attempt's preparation sets ("Play Adjustments",
/// transitions), at the chosen chart's initial tempo in `tempos` played at
/// `speed`, the head being frozen before chart time 0. Classic's `H` is
/// its saved multiplier, which needs no tempo; Floating's is
/// `Solve(R, G, v)` from the selected reference at `speed`. Neither is the
/// snapshot's own `H`, which may be an earlier chart's solve or another
/// mode's, the settings having changed since. A Floating `H` referenced to
/// MAIN, where `tempos` lacks it, is unknown, and so are the MAIN variants.
/// Allocates nothing.
#[must_use]
pub fn project_loading(
    snapshot: &PresentationSnapshot,
    tempos: Option<ChosenTempos>,
    speed: Speed,
) -> Projection {
    let settings = snapshot.options.hispeed();
    let h = match settings.mode {
        SpeedMode::Classic => Some(Ratio::from_hundredths(settings.classic_hispeed_x100)),
        SpeedMode::Floating => tempos
            .and_then(|t| match settings.reference {
                HiSpeedReference::Start => Some(t.start),
                HiSpeedReference::Maximum => Some(t.maximum),
                HiSpeedReference::Minimum => Some(t.minimum),
                HiSpeedReference::Main => t.main,
            })
            .and_then(|r| {
                playback(r, speed)
                    .and_then(|b| {
                        hispeed::solve(b, settings.green_target, &snapshot.options.covers())
                    })
                    .ok()
            }),
    };
    let s = PresentationSnapshot {
        hispeed: h,
        ..*snapshot
    };
    project_tempos(
        &s,
        [
            tempos.map(|t| t.start),
            tempos.and_then(|t| t.main),
            tempos.map(|t| t.minimum),
            tempos.map(|t| t.maximum),
        ],
        speed,
    )
}

/// [`project`] at the original `tempos` (the current, MAIN, minimum and
/// maximum, the variants' order), each played at `speed`.
fn project_tempos(
    snapshot: &PresentationSnapshot,
    tempos: [Option<Ratio>; 4],
    speed: Speed,
) -> Projection {
    let covers = snapshot.options.covers();
    let settings = snapshot.options.hispeed();
    let h = snapshot.hispeed;
    let lift = covers.lift.effective();
    let at = |bpm: Option<Ratio>| bpm.and_then(|b| playback(b, speed).ok());
    let tempos = tempos.map(at);
    let [current, ..] = tempos;
    let mut variants = [None; 8];
    for (pair, bpm) in variants.as_chunks_mut::<2>().0.iter_mut().zip(tempos) {
        for (slot, sudden) in pair.iter_mut().zip([covers.sudden.amount, 0]) {
            *slot = variant(sudden, lift, bpm, h);
        }
    }
    let floating = settings.mode == SpeedMode::Floating;
    let [covered, uncovered, ..] = variants;
    Projection {
        gain: h,
        bpm_current_x100: current.and_then(bpm_x100),
        hispeed_x100: h.and_then(|h| source_hispeed_x100(h, lift)),
        // The effective SUDDEN+ is the configured amount while it is on
        // and 0 while it is off: the current tempo's covered or uncovered
        // variant.
        duration: if covers.sudden.on { covered } else { uncovered },
        variants,
        native_duration: native_duration(current, h, &covers),
        target_green: floating.then_some(settings.green_target),
        floating,
    }
}

/// The duration `6·(1000 − sudden)(1000 − lift)·bd·hd / (25·bn·hn)` ms at
/// `bpm` and `h`, SUDDEN+ and LIFT in ‰; `None` where no field is left
/// above the lift, the tempo or `H` is unknown or 0, the ratio does not
/// fit, or its ms or green number rounds past [`READOUT_MAX`].
#[must_use]
pub fn variant(sudden: u16, lift: u16, bpm: Option<Ratio>, h: Option<Ratio>) -> Option<Ratio> {
    let (bpm, h) = (bpm?, h?);
    if lift >= MAX_COVER {
        return None;
    }
    let left = |a: u16| u128::from(MAX_COVER.saturating_sub(a));
    let t = cancelled(
        [
            6 * left(sudden) * left(lift),
            u128::from(bpm.den()),
            u128::from(h.den()),
        ],
        [25, u128::from(bpm.num()), u128::from(h.num())],
    )
    .ok()?;
    readable(t).then_some(t)
}

/// Whether the ms and the green number of the duration `t` both round
/// half up within [`READOUT_MAX`]. The ms do exactly when
/// `n / d < MAX + 1/2`, that is `2n < (2·MAX + 1)·d`; the green number
/// `3t/5` is at most `t`, so it rounds no higher and needs no check of
/// its own. With `u64` terms both sides fit a `u128`.
fn readable(t: Ratio) -> bool {
    let (n, d) = (u128::from(t.num()), u128::from(t.den()));
    2 * n < (2 * MAX + 1) * d
}

/// The native duration `T` from [`hispeed::duration_ms`], if readable.
fn native_duration(bpm: Option<Ratio>, h: Option<Ratio>, covers: &Covers) -> Option<Ratio> {
    let t = hispeed::duration_ms(bpm?, h?, covers).ok()?;
    readable(t).then_some(t)
}

/// `⌊100000·hn / (hd·(1000 − lift))⌋`, where a field is left.
fn source_hispeed_x100(h: Ratio, lift: u16) -> Option<u32> {
    let left = u128::from(MAX_COVER.checked_sub(lift).filter(|&l| l > 0)?);
    let n = 100_000 * u128::from(h.num()) / (u128::from(h.den()) * left);
    u32::try_from(n).ok().filter(|&v| u128::from(v) <= MAX)
}

/// The original tempo `bpm` played at `speed` in floored hundredths of a
/// BPM, as [`Projection::bpm_current_x100`] gives a current tempo; `None`
/// past [`READOUT_MAX`] or unrepresentable.
#[must_use]
pub fn playback_x100(bpm: Ratio, speed: Speed) -> Option<u32> {
    playback(bpm, speed).ok().and_then(bpm_x100)
}

/// `⌊100·bpm⌋`, within [`READOUT_MAX`].
fn bpm_x100(bpm: Ratio) -> Option<u32> {
    let n = 100 * u128::from(bpm.num()) / u128::from(bpm.den());
    u32::try_from(n).ok().filter(|&v| u128::from(v) <= MAX)
}

#[cfg(test)]
mod tests {
    use bms_model::{Speed, Tempo, TempoMeta, TimeUs};

    use super::{ChosenTempos, project, project_loading};
    use crate::adjustment::PresentationSnapshot;
    use crate::hispeed::{
        Cover, Covers, HiSpeedReference, HiSpeedSettings, PlayOptions, Ratio, References, SpeedMode,
    };

    fn snapshot(
        hispeed: HiSpeedSettings,
        covers: Covers,
        h: Option<Ratio>,
    ) -> PresentationSnapshot {
        PresentationSnapshot {
            options: PlayOptions::new(hispeed, covers).unwrap(),
            hispeed: h,
            target: None,
            display_offset_us: 0,
            adjusting: false,
            generation: 0,
            sequence: 1,
            epoch: 0,
            scratch: crate::ScratchInput::NONE,
        }
    }

    fn floating(reference: HiSpeedReference) -> HiSpeedSettings {
        HiSpeedSettings {
            mode: SpeedMode::Floating,
            reference,
            green_target: 300,
            ..HiSpeedSettings::default()
        }
    }

    fn tempos(start: u64, minimum: u64, maximum: u64) -> Option<ChosenTempos> {
        Some(ChosenTempos {
            start: Ratio::integer(start),
            minimum: Ratio::integer(minimum),
            maximum: Ratio::integer(maximum),
            main: None,
        })
    }

    fn ms(r: Option<Ratio>) -> Option<u64> {
        r.map(Ratio::round_half_up)
    }

    /// Floating from START at 120 BPM, G 300 and SUDDEN+ 300: `H` 2.8, the
    /// hi-speed 280, 500 ms, whatever `H` the snapshot holds (an earlier
    /// chart's is never borrowed); the current, minimum and maximum
    /// tempos' variants are known and MAIN's are not; and the play's own
    /// projection agrees once the preparation has set that `H`.
    #[test]
    fn a_floating_loading_frame_solves_from_the_chosen_start() {
        let covers = Covers {
            sudden: Cover {
                amount: 300,
                on: true,
            },
            ..Covers::default()
        };
        let s = snapshot(floating(HiSpeedReference::Start), covers, Ratio::new(9, 1));
        let p = project_loading(&s, tempos(120, 60, 240), Speed::NORMAL);
        assert_eq!(p.gain, Ratio::new(14, 5));
        assert_eq!(p.bpm_current_x100, Some(12_000));
        assert_eq!(p.hispeed_x100, Some(280));
        assert_eq!(ms(p.duration), Some(500));
        let [c, cu, m, mu, lo, lou, hi, hiu] = p.variants;
        assert!([c, cu, lo, lou, hi, hiu].iter().all(Option::is_some));
        assert_eq!((m, mu), (None, None));
        assert_eq!((ms(lo), ms(hi)), (Some(1_000), Some(250)));
        let refs = References {
            start: Ratio::integer(120),
            maximum: Ratio::integer(240),
            main: Ratio::integer(120),
            minimum: Ratio::integer(60),
        };
        let prepared = PresentationSnapshot {
            hispeed: Ratio::new(14, 5),
            ..s
        };
        let play = project(
            &prepared,
            Some(Ratio::integer(120)),
            Some(refs),
            Speed::NORMAL,
        );
        assert_eq!(
            (play.gain, play.hispeed_x100, play.duration),
            (p.gain, p.hispeed_x100, p.duration)
        );
        assert_eq!((play.variants[4], play.variants[6]), (lo, hi));
    }

    /// Floating from MAX and MIN solves from those tempos, and a practice
    /// speed scales the tempos once: START 120 at 150 % reads 180 BPM and
    /// solves to `H` 8/3.
    #[test]
    fn floating_follows_the_reference_and_the_speed() {
        let none = Covers::default();
        let max = snapshot(floating(HiSpeedReference::Maximum), none, None);
        let p = project_loading(&max, tempos(120, 60, 240), Speed::NORMAL);
        assert_eq!(p.gain, Ratio::new(2, 1));
        let min = snapshot(floating(HiSpeedReference::Minimum), none, None);
        let p = project_loading(&min, tempos(120, 60, 240), Speed::NORMAL);
        assert_eq!(p.gain, Ratio::new(8, 1));
        let start = snapshot(floating(HiSpeedReference::Start), none, None);
        let fast = Speed::from_twentieths(30).unwrap();
        let p = project_loading(&start, tempos(120, 60, 240), fast);
        assert_eq!(p.bpm_current_x100, Some(18_000));
        assert_eq!(p.gain, Ratio::new(8, 3));
        assert_eq!(ms(p.duration), Some(500));
    }

    /// A Floating `H` referenced to MAIN, with no MAIN or no tempos, is
    /// unknown, and so is everything that depends on it; the tempo needs
    /// the tempos alone.
    #[test]
    fn floating_without_its_reference_is_unknown() {
        let none = Covers::default();
        let main = snapshot(floating(HiSpeedReference::Main), none, Ratio::new(3, 1));
        let p = project_loading(&main, tempos(120, 60, 240), Speed::NORMAL);
        assert_eq!((p.gain, p.hispeed_x100, p.duration), (None, None, None));
        assert_eq!(p.bpm_current_x100, Some(12_000));
        assert_eq!(p.variants, [None; 8]);
        let start = snapshot(floating(HiSpeedReference::Start), none, None);
        let p = project_loading(&start, None, Speed::NORMAL);
        assert_eq!((p.gain, p.bpm_current_x100, p.duration), (None, None, None));
    }

    /// A Floating `H` referenced to a MAIN that is no whole BPM (150.5)
    /// solves from it exactly, and the hi-speed, the duration and every
    /// variant, MAIN's included, equal the play's own projection once the
    /// preparation has set that `H` from the same references.
    #[test]
    fn a_floating_loading_frame_solves_from_the_chosen_main() {
        let covers = Covers {
            sudden: Cover {
                amount: 250,
                on: true,
            },
            ..Covers::default()
        };
        let main = Ratio::new(301, 2).unwrap();
        let chosen = tempos(120, 60, 240).map(|t| ChosenTempos {
            main: Some(main),
            ..t
        });
        let s = snapshot(floating(HiSpeedReference::Main), covers, Ratio::new(9, 1));
        let p = project_loading(&s, chosen, Speed::NORMAL);
        let h = crate::hispeed::solve(main, 300, &covers).unwrap();
        assert_eq!(p.gain, Some(h));
        assert!(p.hispeed_x100.is_some() && p.duration.is_some());
        assert!(p.variants.iter().all(Option::is_some));
        let refs = References {
            start: Ratio::integer(120),
            maximum: Ratio::integer(240),
            main,
            minimum: Ratio::integer(60),
        };
        let prepared = PresentationSnapshot {
            hispeed: Some(h),
            ..s
        };
        let play = project(
            &prepared,
            Some(Ratio::integer(120)),
            Some(refs),
            Speed::NORMAL,
        );
        assert_eq!(
            (play.gain, play.hispeed_x100, play.duration, play.variants),
            (p.gain, p.hispeed_x100, p.duration, p.variants)
        );
    }

    /// Classic takes its saved multiplier whatever the reference and
    /// whatever `H` the snapshot holds: 3.00 at 120 BPM is 667 ms; without
    /// the tempos its hi-speed is still known.
    #[test]
    fn classic_takes_its_saved_multiplier() {
        let classic = HiSpeedSettings {
            mode: SpeedMode::Classic,
            reference: HiSpeedReference::Main,
            classic_hispeed_x100: 300,
            ..HiSpeedSettings::default()
        };
        for h in [Ratio::new(3, 1), Ratio::new(7, 2), None] {
            let s = snapshot(classic, Covers::default(), h);
            let p = project_loading(&s, tempos(120, 120, 120), Speed::NORMAL);
            assert_eq!(p.gain, Ratio::new(3, 1), "{h:?}");
            assert_eq!(p.hispeed_x100, Some(300), "{h:?}");
            assert_eq!(ms(p.duration), Some(667), "{h:?}");
        }
        let s = snapshot(classic, Covers::default(), None);
        let p = project_loading(&s, None, Speed::NORMAL);
        assert_eq!(
            (p.gain, p.hispeed_x100, p.duration),
            (Ratio::new(3, 1), Some(300), None)
        );
    }

    /// The select screen's panel switches Floating to Classic between
    /// attempts (`Adjustment::set_options`), whatever `H` the reducer held
    /// before: none before any play, an earlier chart's solve after a
    /// Floating play. A loading frame of the next chart reads Classic's
    /// saved multiplier either way.
    #[test]
    fn a_switch_to_classic_reads_the_saved_multiplier() {
        use crate::adjustment::{Adjustment, ControlRoles, NoTempo};
        let classic = |o: PlayOptions| {
            let h = HiSpeedSettings {
                mode: SpeedMode::Classic,
                classic_hispeed_x100: 250,
                ..o.hispeed()
            };
            PlayOptions::new(h, o.covers()).unwrap()
        };
        let floating = PlayOptions::default();
        assert_eq!(floating.hispeed().mode, SpeedMode::Floating);
        let tempos = tempos(150, 150, 150);
        // Before any play: the reducer has no `H`.
        let mut before = Adjustment::new(floating, ControlRoles::default(), TimeUs(0), 0);
        before.set_options(classic(floating));
        // After a Floating play at 120 BPM: its solve, `H` 4.
        let mut after = Adjustment::new(floating, ControlRoles::default(), TimeUs(0), 0);
        let refs = References::all(Ratio::integer(120));
        after
            .attach(TimeUs(-2_000_000), Some(refs), Speed::NORMAL, &NoTempo)
            .unwrap();
        assert_eq!(after.snapshot().hispeed, Ratio::new(4, 1));
        after.set_options(classic(floating));
        for (case, a) in [("before", &before), ("after", &after)] {
            let p = project_loading(&a.snapshot(), tempos, Speed::NORMAL);
            assert_eq!(p.gain, Ratio::new(5, 2), "{case}");
            assert_eq!(p.hispeed_x100, Some(250), "{case}");
            // 240 000 / (150 · 2.5) = 640 ms.
            assert_eq!(ms(p.duration), Some(640), "{case}");
        }
    }

    /// The chosen tempos are the summary's and the entry's MAIN, exact;
    /// without a MAIN the others stay known.
    #[test]
    fn chosen_tempos_are_exact() {
        let t = |bpm: i64| Tempo::from_milli(bpm * 1_000).unwrap();
        let meta = TempoMeta {
            initial: t(150),
            min: t(75),
            max: t(300),
            speed: Speed::NORMAL,
        };
        assert_eq!(ChosenTempos::of(&meta, None), tempos(150, 75, 300));
        let main = Tempo::from_milli(150_500).unwrap();
        assert_eq!(
            ChosenTempos::of(&meta, Some(main)).and_then(|t| t.main),
            Ratio::new(301, 2)
        );
    }
}
