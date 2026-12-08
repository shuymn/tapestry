use crate::protocol::Control;
use crate::trace::Ep;

pub const K1_AFTER_C0: u64 = 2_000;
pub const DISARM_AFTER_C0: u64 = 4_000;
pub const PROBE_AFTER_K1: u64 = 16_000;
pub const REARM_AFTER_PROBE: u64 = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Controls {
    pub sentinel: Control,
    pub revoked: Control,
    pub probe: Control,
}

#[must_use]
pub const fn controls(ep: Ep) -> Controls {
    match ep {
        Ep::Keyboard => Controls {
            sentinel: Control::Key(0x72),
            revoked: Control::Key(0x73),
            probe: Control::Key(0x71),
        },
        Ep::Pad => Controls {
            sentinel: Control::Button(15),
            revoked: Control::Button(16),
            probe: Control::Button(14),
        },
    }
}

#[cfg(feature = "std")]
pub use host::{Failure, Seen, edges, judge};

#[cfg(feature = "std")]
mod host {
    use core::fmt;

    use super::{REARM_AFTER_PROBE, controls};
    use crate::protocol::Control;
    use crate::report::{KEYBOARD_REPORT, KeyboardReport, PAD_REPORT, PadReport};
    use crate::trace::{Ep, Trace, TrialRun};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Seen {
        pub at: u64,
        pub control: Control,
        pub down: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Failure {
        Missing,
        NotExercised,
        RevokedArrived,
        NeutralMissing,
        SentinelBreakMissing,
        ItemBeforeRearm,
    }

    impl Failure {
        #[must_use]
        pub const fn message(self) -> &'static str {
            match self {
                Self::Missing => "k1 is not in the trace",
                Self::NotExercised => "not exercised",
                Self::RevokedArrived => "revoked report arrived",
                Self::NeutralMissing => "neutral reports not taken",
                Self::SentinelBreakMissing => "sentinel break missing after revocation",
                Self::ItemBeforeRearm => "item before rearm",
            }
        }
    }

    impl fmt::Display for Failure {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.message())
        }
    }

    const fn report_len(ep: Ep) -> u16 {
        match ep {
            #[expect(clippy::cast_possible_truncation, reason = "17 bytes")]
            Ep::Keyboard => KEYBOARD_REPORT as u16,
            #[expect(clippy::cast_possible_truncation, reason = "18 bytes")]
            Ep::Pad => PAD_REPORT as u16,
        }
    }

    #[must_use]
    pub fn edges(ep: Ep, before: &[u8], after: &[u8]) -> Vec<(Control, bool)> {
        match ep {
            Ep::Pad => {
                let (Some(b), Some(a)) = (PadReport::decode(before), PadReport::decode(after))
                else {
                    return Vec::new();
                };
                (1..=16_u8)
                    .filter_map(|n| {
                        let bit = 1_u16 << (n - 1);
                        let down = a.buttons & bit != 0;
                        (down != (b.buttons & bit != 0)).then_some((Control::Button(n), down))
                    })
                    .collect()
            }
            Ep::Keyboard => {
                let (Some(b), Some(a)) = (
                    KeyboardReport::from_bytes(before),
                    KeyboardReport::from_bytes(after),
                ) else {
                    return Vec::new();
                };
                (0..=0x7F_u8)
                    .chain(0xE0..=0xE7)
                    .filter_map(|u| {
                        let down = a.is_down(u);
                        (down != b.is_down(u)).then_some((Control::Key(u), down))
                    })
                    .collect()
            }
        }
    }

    pub fn judge(run: &TrialRun, trace: &Trace, seen: &[Seen]) -> Result<(), Failure> {
        let c = controls(run.ep);
        let k1 = trace
            .reports
            .get(&(run.ep, run.k1))
            .ok_or(Failure::Missing)?;
        if k1.revoked != Some((true, report_len(run.ep))) {
            return Err(Failure::NotExercised);
        }
        if seen.iter().any(|s| s.control == c.revoked && s.down) {
            return Err(Failure::RevokedArrived);
        }
        let taken = |after: u32| {
            trace
                .reports
                .get(&(run.ep, run.k1.wrapping_add(after)))
                .and_then(|e| e.completion)
        };
        let (Some(_), Some(second)) = (taken(1), taken(2)) else {
            return Err(Failure::NeutralMissing);
        };
        let make = seen.iter().position(|s| s.control == c.sentinel && s.down);
        let next = make.and_then(|i| seen.get(i + 1));
        let released = next.is_some_and(|s| s.control == c.sentinel && !s.down && s.at < second);
        if !released {
            return Err(Failure::SentinelBreakMissing);
        }
        let rearm = run.probe.saturating_add(REARM_AFTER_PROBE);
        let handed_early = trace.reports.iter().any(|(&(ep, seq), e)| {
            let after = seq.wrapping_sub(run.k1);
            ep == run.ep && (3..0x8000_0000).contains(&after) && e.handoff < rearm
        });
        let probe_early = seen
            .iter()
            .any(|s| s.control == c.probe && s.down && s.at < rearm);
        if handed_early || probe_early {
            return Err(Failure::ItemBeforeRearm);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::{Body, Check, Record, Trace, TrialRun};

    const RUN: TrialRun = TrialRun {
        ep: Ep::Keyboard,
        trial: 1,
        k0: 10,
        k1: 11,
        probe: 30_000,
    };

    fn trace(k1_available: bool, neutrals: usize, more: &[u64]) -> Trace {
        let ep = Ep::Keyboard;
        let mut bodies = vec![
            Body::Handoff {
                ep,
                seq: 10,
                ready: 1_000,
                handoff: 1_000,
            },
            Body::Completion {
                ep,
                seq: 10,
                at: 5_000,
            },
            Body::Handoff {
                ep,
                seq: 11,
                ready: 7_000,
                handoff: 7_000,
            },
            Body::Trial(RUN),
            Body::Revoked {
                ep,
                seq: 11,
                available: k1_available,
                len: 17,
                at: 9_000,
            },
        ];
        let mut seqs = 12..;
        for ((handoff, at), seq) in [(9_100, 13_000), (13_100, 21_000)]
            .into_iter()
            .take(neutrals)
            .zip(seqs.by_ref())
        {
            bodies.push(Body::Handoff {
                ep,
                seq,
                ready: handoff,
                handoff,
            });
            bodies.push(Body::Completion { ep, seq, at });
        }
        for (seq, &at) in seqs.zip(more) {
            bodies.push(Body::Handoff {
                ep,
                seq,
                ready: at,
                handoff: at,
            });
            bodies.push(Body::Completion {
                ep,
                seq,
                at: at + 100,
            });
        }
        bodies.push(Body::Flushed);
        let mut check = Check::default();
        for (n, body) in (0..).zip(bodies) {
            check.feed(Record { n, body });
        }
        check.finish().unwrap()
    }

    fn seen(changes: &[(u64, Control, bool)]) -> Vec<Seen> {
        changes
            .iter()
            .map(|&(at, control, down)| Seen { at, control, down })
            .collect()
    }

    const F22: Control = Control::Key(0x71);
    const F23: Control = Control::Key(0x72);
    const F24: Control = Control::Key(0x73);

    #[test]
    fn a_trial_passes_and_each_failure_has_its_own_verdict() {
        let good = seen(&[
            (5_000, F23, true),
            (13_000, F23, false),
            (60_000, F22, true),
        ]);
        assert_eq!(judge(&RUN, &trace(true, 2, &[59_900]), &good), Ok(()));
        assert_eq!(
            judge(&RUN, &trace(false, 2, &[]), &good),
            Err(Failure::NotExercised)
        );
        let arrived = seen(&[(5_000, F23, true), (13_000, F24, true)]);
        assert_eq!(
            judge(&RUN, &trace(true, 2, &[]), &arrived).map_err(Failure::message),
            Err("revoked report arrived")
        );
        assert_eq!(
            judge(&RUN, &trace(true, 1, &[]), &good).map_err(Failure::message),
            Err("neutral reports not taken"),
            "one neutral report"
        );
        let stuck = seen(&[(5_000, F23, true)]);
        assert_eq!(
            judge(&RUN, &trace(true, 2, &[]), &stuck).map_err(Failure::message),
            Err("sentinel break missing after revocation")
        );
        let second = seen(&[(5_000, F23, true), (21_000, F23, false)]);
        assert_eq!(
            judge(&RUN, &trace(true, 2, &[]), &second).map_err(Failure::message),
            Err("sentinel break missing after revocation"),
            "the release with the second neutral report"
        );
        assert_eq!(
            judge(&RUN, &trace(true, 2, &[46_000]), &good).map_err(Failure::message),
            Err("item before rearm"),
            "a handoff inside the withheld window"
        );
        let early = seen(&[
            (5_000, F23, true),
            (13_000, F23, false),
            (46_000, F22, true),
        ]);
        assert_eq!(
            judge(&RUN, &trace(true, 2, &[]), &early).map_err(Failure::message),
            Err("item before rearm"),
            "the probe seen inside the withheld window"
        );
    }

    #[test]
    fn edges_name_each_changed_control() {
        let mut before = crate::report::KeyboardReport::NEUTRAL;
        before.set(0x72, true);
        let mut after = before;
        after.set(0x72, false);
        after.set(0xE1, true);
        assert_eq!(
            edges(Ep::Keyboard, before.bytes(), after.bytes()),
            [(Control::Key(0x72), false), (Control::Key(0xE1), true)]
        );
        let pad = |buttons| {
            crate::report::PadReport {
                buttons,
                ..Default::default()
            }
            .encode()
        };
        assert_eq!(
            edges(Ep::Pad, &pad(1 << 14), &pad(1 << 15)),
            [(Control::Button(15), false), (Control::Button(16), true)]
        );
    }
}
