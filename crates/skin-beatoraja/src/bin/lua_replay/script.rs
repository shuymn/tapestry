use bms_model::{
    Chart, ChartBuilder, HeaderValue, JudgmentHeader, JudgmentHeaderName, Lane, TimeUs,
};
use eval::{
    Binding, ControlId, DeviceProfile, Evaluator, InputKind, InputStart, JudgeEvent,
    PhysicalInputEvent, Section, SourceId, SourceProfile, Tally,
};

#[derive(Clone, Debug)]
pub struct Script {
    pub name: &'static str,
    pub notes: usize,
    pub origin: i64,
    pub phases: Vec<Phase>,
    pub fix_hispeed: u8,
    pub tempo: Vec<(i64, i64)>,
    pub total: Option<i64>,
}

#[derive(Clone, Debug)]
pub enum Phase {
    Loading { len_us: i64 },
    Page { len_us: i64 },
    Round(Round),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Tail,
    Quit(i64),
    QuitClosing(i64),
    Fail,
    Unbuilt(i64),
}

#[derive(Clone, Debug)]
pub struct Round {
    pub section: bool,
    pub presses: Vec<Option<i64>>,
    pub ghosts: Vec<i64>,
    pub extra: Vec<i64>,
    pub end: End,
    pub survival: bool,
}

pub struct Step<'e, 'a> {
    pub now: TimeUs,
    pub rel_us: i64,
    pub effects: &'e [JudgeEvent],
    pub ev: &'e Evaluator<'a>,
    pub closing: Option<TimeUs>,
    pub fading: Option<TimeUs>,
}

const BPM: i64 = 150_000;
const FIRST: i64 = 1_000_000;
const GAP: i64 = 400_000;
pub const LEAD: i64 = 1_000_000;
const TAIL: i64 = 2_000_000;
const CLOSING: i64 = 500_000;
pub const ENDING_SPAN: i64 = 30_000_000;
pub const STATE_AT_ZERO: i64 = 1_500_000;
pub const STEP: i64 = 4_167;
const OUTSIDE: i64 = 500_000;

impl Round {
    pub fn on_time(notes: usize, section: bool) -> Self {
        Self {
            section,
            presses: vec![Some(0); notes],
            ghosts: Vec::new(),
            extra: Vec::new(),
            end: End::Tail,
            survival: false,
        }
    }
}

impl Script {
    fn whole(name: &'static str, round: Round) -> Self {
        Self {
            name,
            notes: round.presses.len(),
            origin: STATE_AT_ZERO - LEAD,
            phases: vec![Phase::Round(round)],
            fix_hispeed: 0,
            tempo: Vec::new(),
            total: None,
        }
    }

    pub fn full() -> Self {
        Self::whole("full", Round::on_time(7, false))
    }

    pub fn mixed() -> Self {
        let mut r = Round::on_time(13, false);
        r.presses = vec![
            Some(0),
            Some(30_000),
            Some(-60_000),
            Some(0),
            None,
            Some(110_000),
            Some(0),
            Some(-25_000),
            None,
            Some(0),
            Some(70_000),
            Some(0),
            Some(-140_000),
        ];
        r.ghosts = vec![FIRST + GAP * 4 + GAP / 2, FIRST + GAP * 9 + GAP / 2];
        Self::whole("mixed", r)
    }

    pub fn practice(name: &'static str, rounds: Vec<Round>) -> Self {
        let mut phases = vec![
            Phase::Loading { len_us: OUTSIDE },
            Phase::Page { len_us: OUTSIDE },
        ];
        for r in rounds {
            phases.push(Phase::Round(r));
            phases.push(Phase::Page { len_us: OUTSIDE });
        }
        Self {
            name,
            notes: 7,
            origin: 0,
            phases,
            fix_hispeed: 0,
            tempo: Vec::new(),
            total: None,
        }
    }

    pub fn rounds() -> Self {
        let r1 = Round::on_time(7, true);
        let mut r2 = Round::on_time(7, true);
        r2.end = End::Quit(Self::note_time(2) + 100_000);
        let r3 = Round::on_time(7, true);
        Self::practice("rounds", vec![r1, r2, r3])
    }

    pub fn closing() -> Self {
        let mut r1 = Round::on_time(7, true);
        r1.survival = true;
        r1.presses[0] = None;
        r1.end = End::Fail;
        let mut r2 = Round::on_time(7, true);
        r2.end = End::QuitClosing(Self::note_time(1) + 100_000);
        Self::practice("closing", vec![r1, r2])
    }

    pub fn named(name: &str) -> Option<Self> {
        match name {
            "full" => Some(Self::full()),
            "mixed" => Some(Self::mixed()),
            "rounds" => Some(Self::rounds()),
            "closing" => Some(Self::closing()),
            _ => None,
        }
    }

    pub fn round_mut(&mut self, i: usize) -> Option<&mut Round> {
        self.phases
            .iter_mut()
            .filter_map(|p| match p {
                Phase::Round(r) => Some(r),
                _ => None,
            })
            .nth(i)
    }

    pub fn note_time(i: usize) -> i64 {
        FIRST + GAP * i64::try_from(i).unwrap_or(i64::MAX / GAP)
    }

    pub fn chart(&self) -> Chart {
        let b = self
            .tempo
            .iter()
            .fold(ChartBuilder::new(BPM), |b, &(at, milli)| {
                b.bpm(TimeUs(at), milli)
            });
        let mut chart = (0..self.notes)
            .fold(b, |b, i| b.tap(lane(), TimeUs(Self::note_time(i))))
            .build()
            .expect("a self-made chart builds");
        chart.meta.judgment_headers = self
            .total
            .map(|t| JudgmentHeader {
                name: JudgmentHeaderName::Total,
                value: HeaderValue::integer(t),
            })
            .into_iter()
            .collect();
        chart
    }

    pub fn last_note(&self) -> TimeUs {
        TimeUs(Self::note_time(self.notes.saturating_sub(1)))
    }

    pub fn section(&self, starts: Vec<rules::GaugeValue>) -> Section {
        Section {
            start: TimeUs(0),
            end: TimeUs(self.last_note().0 + GAP),
            lead_in: TimeUs(LEAD),
            initial_gauges: starts,
        }
    }
}

impl Round {
    fn inputs(&self) -> Vec<PhysicalInputEvent> {
        let mut at: Vec<i64> = self
            .presses
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.map(|d| Script::note_time(i) + d))
            .chain(self.ghosts.iter().copied())
            .collect();
        at.sort_unstable();
        let mut out = Vec::new();
        for t in at {
            out.push(set(t, 1));
            out.push(set(t + 50_000, 0));
        }
        out.sort_by_key(|e| e.received.0);
        out
    }

    fn last_time(&self, last_note: i64, ending: game::PlayEnding) -> (i64, Option<TimeUs>, bool) {
        if self.section {
            return (last_note + TAIL, None, false);
        }
        let held = game::hold_until(game::finish_point(TimeUs(last_note)), ending);
        let (end, fade) = match game::fade_deadline(held, ending.fadeout) {
            Some(end) => (end.0, Some(held)),
            None => (held.0, None),
        };
        let cap = last_note.saturating_add(ENDING_SPAN);
        if end <= cap {
            (end, fade, false)
        } else {
            (cap, fade.filter(|f| f.0 <= cap), true)
        }
    }

    fn times(&self, until: i64) -> Vec<i64> {
        let mut t: Vec<i64> = (0..)
            .map(|k: i64| -LEAD + k * STEP)
            .take_while(|&t| t <= until)
            .collect();
        t.extend(self.inputs().iter().map(|e| e.received.0));
        t.extend(self.extra.iter().copied());
        t.retain(|&x| x <= until);
        t.sort_unstable();
        t.dedup();
        t
    }

    pub fn play(
        &self,
        chart: &Chart,
        preset: &rules::RulePreset,
        section: Option<&Section>,
        (last, shown, ending): (i64, usize, game::PlayEnding),
        judged: &dyn Fn(&Tally),
        mut frame: impl FnMut(&Step<'_, '_>) -> Result<(), String>,
    ) -> Result<(Tally, i64, bool), String> {
        let device = device();
        let start = InputStart {
            opened_at: TimeUs(-LEAD),
            held: Vec::new(),
        };
        let inputs = self.inputs();
        let (end, fade, ending_cut) = self.last_time(last, ending);
        let new_ev = || {
            Evaluator::new(
                chart,
                preset,
                bms_model::LnMode::Ln,
                &device,
                &start,
                section,
                inputs.len() + 1,
            )
            .map_err(|e| format!("evaluator: {e:?}"))
        };
        let mut out = Vec::new();
        let mut ev = new_ev()?;
        let mut next = 0;
        let cut = match self.end {
            End::Quit(t) | End::QuitClosing(t) => t,
            End::Unbuilt(t) => t - 1,
            End::Tail | End::Fail => end,
        };
        let mut failed: Option<TimeUs> = None;
        let mut times = self.times(cut);
        if let Some(f) = fade.filter(|f| f.0 <= cut) {
            times.push(f.0);
            times.sort_unstable();
            times.dedup();
        }
        if matches!(self.end, End::Quit(_) | End::QuitClosing(_)) && times.last() != Some(&cut) {
            times.push(cut);
        }
        for now in times {
            while let Some(i) = inputs.get(next).filter(|i| i.received.0 <= now) {
                ev.push_input(*i).map_err(|e| format!("input: {e:?}"))?;
                next += 1;
            }
            out.clear();
            ev.advance_to(TimeUs(now), &mut out)
                .map_err(|e| format!("advance: {e:?}"))?;
            judged(ev.tally());
            frame(&Step {
                now: TimeUs(now),
                rel_us: now + LEAD,
                effects: &out,
                ev: &ev,
                closing: None,
                fading: fade.filter(|f| now >= f.0),
            })?;
            if self.end == End::Fail
                && let Some(f) = ev.gauges().get(shown).and_then(|g| g.failed_at)
            {
                failed = Some(f.max(TimeUs(now)));
                break;
            }
        }
        let closing = match self.end {
            End::QuitClosing(t) => Some(TimeUs(t)),
            End::Fail => failed,
            _ => None,
        };
        let mut last_rel = cut + LEAD;
        if let Some(c) = closing {
            let mut now = c.0;
            while now + STEP <= c.0 + CLOSING {
                now += STEP;
                last_rel = now + LEAD;
                frame(&Step {
                    now: TimeUs(now),
                    rel_us: last_rel,
                    effects: &[],
                    ev: &ev,
                    closing,
                    fading: None,
                })?;
            }
        }
        if let End::Unbuilt(_) = self.end {
            while let Some(i) = inputs.get(next) {
                ev.push_input(*i).map_err(|e| format!("input: {e:?}"))?;
                next += 1;
            }
            out.clear();
            ev.advance_to(TimeUs(end), &mut out)
                .map_err(|e| format!("advance: {e:?}"))?;
            judged(ev.tally());
            last_rel = end + LEAD;
        }
        Ok((*ev.tally(), last_rel + STEP, ending_cut))
    }
}

impl Phase {
    pub fn outside_len(&self) -> Option<i64> {
        match self {
            Self::Loading { len_us } | Self::Page { len_us } => Some(*len_us),
            Self::Round(_) => None,
        }
    }
}

fn lane() -> Lane {
    Lane::new(1).expect("key 1")
}

fn set(at: i64, value: i32) -> PhysicalInputEvent {
    PhysicalInputEvent {
        received: TimeUs(at),
        source: SourceId(0),
        kind: InputKind::Control {
            control: ControlId(1),
            value,
        },
    }
}

fn device() -> DeviceProfile {
    DeviceProfile {
        sources: vec![SourceProfile {
            input_offset: TimeUs(0),
            bindings: Lane::all()
                .map(|l| Binding {
                    control: ControlId(u32::try_from(l.index()).unwrap_or(u32::MAX)),
                    lane: l,
                })
                .collect(),
            axes: Vec::new(),
        }],
    }
}
