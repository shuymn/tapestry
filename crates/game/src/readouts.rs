#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::Speed;

use crate::adjustment::{PresentationSnapshot, playback};

use crate::hispeed::{
    self, Covers, HiSpeedReference, MAX_COVER, Ratio, References, SpeedMode, cancelled,
};

pub const READOUT_MAX: i32 = i32::MAX - 1;

const MAX: u128 = READOUT_MAX.unsigned_abs() as u128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Projection {
    pub gain: Option<Ratio>,
    pub bpm_current_x100: Option<u32>,
    pub hispeed_x100: Option<u32>,
    pub duration: Option<Ratio>,
    pub variants: [Option<Ratio>; 8],
    pub native_duration: Option<Ratio>,
    pub target_green: Option<u32>,
    pub floating: bool,
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChosenTempos {
    pub start: Ratio,
    pub minimum: Ratio,
    pub maximum: Ratio,
    pub main: Option<Ratio>,
}

impl ChosenTempos {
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
        duration: if covers.sudden.on { covered } else { uncovered },
        variants,
        native_duration: native_duration(current, h, &covers),
        target_green: floating.then_some(settings.green_target),
        floating,
    }
}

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

fn readable(t: Ratio) -> bool {
    let (n, d) = (u128::from(t.num()), u128::from(t.den()));
    2 * n < (2 * MAX + 1) * d
}

fn native_duration(bpm: Option<Ratio>, h: Option<Ratio>, covers: &Covers) -> Option<Ratio> {
    let t = hispeed::duration_ms(bpm?, h?, covers).ok()?;
    readable(t).then_some(t)
}

fn source_hispeed_x100(h: Ratio, lift: u16) -> Option<u32> {
    let left = u128::from(MAX_COVER.checked_sub(lift).filter(|&l| l > 0)?);
    let n = 100_000 * u128::from(h.num()) / (u128::from(h.den()) * left);
    u32::try_from(n).ok().filter(|&v| u128::from(v) <= MAX)
}

#[must_use]
pub fn playback_x100(bpm: Ratio, speed: Speed) -> Option<u32> {
    playback(bpm, speed).ok().and_then(bpm_x100)
}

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
        let mut before = Adjustment::new(floating, ControlRoles::default(), TimeUs(0), 0);
        before.set_options(classic(floating));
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
            assert_eq!(ms(p.duration), Some(640), "{case}");
        }
    }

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
