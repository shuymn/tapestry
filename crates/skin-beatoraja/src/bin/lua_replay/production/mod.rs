pub mod compare;
#[cfg(test)]
mod readouts_tests;

use std::collections::BTreeMap;

use bms_model::{Chart, Tempo, TimeUs};
use game::adjustment::TempoMap as _;
use skin_beatoraja::lua::replay::Recorded;
use skin_model::present::trace::{self, Event};
use skin_model::{
    AtlasLimits, Attempt, BpmRange, ChartMetadata, CoverSettings, FrameReadouts, Gain, GaugeDesc,
    LaneView, Layout, LoadState, LoadingField, LoadingFrame, PlayContext, QuadBatch, READOUT_MAX,
    Side, Skin, SkinFrame, Variant, field, loading_field,
};

use crate::inputs::FrameInputs;
use crate::script::{End, Phase, STEP, Script};

#[cfg(test)]
thread_local! {
    pub static SCORE_SKEW: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    pub static SCORE_BASIS: std::cell::Cell<Option<(u32, u32)>> =
        const { std::cell::Cell::new(None) };
}

fn play_score(main: Option<Tempo>) -> skin_model::PlayScore<'static> {
    #[cfg(test)]
    if let Some((best, target)) = SCORE_BASIS.with(std::cell::Cell::get) {
        return skin_model::PlayScore {
            basis: skin_model::ScoreBasis {
                best,
                best_known: true,
                target,
                seeded: false,
            },
            main,
            ..skin_model::PlayScore::NONE
        };
    }
    skin_model::PlayScore {
        main,
        ..skin_model::PlayScore::NONE
    }
}

struct ChartTempo {
    provider: game::AttemptTempo,
    range: Option<BpmRange>,
    main: Option<Tempo>,
}

impl ChartTempo {
    fn of(chart: &Chart) -> Self {
        let provider = game::AttemptTempo::prepare(chart, None);
        let meta = *provider.meta();
        let x100 = |t: Tempo| readout(t.units() / (Tempo::UNITS_PER_BPM / 100));
        let range = x100(meta.min)
            .zip(x100(meta.max))
            .map(|(min_x100, max_x100)| BpmRange { min_x100, max_x100 });
        let main = provider.references().ok().and_then(|r| {
            let (num, den) = (u128::from(r.main.num()), u128::from(r.main.den()));
            Tempo::from_units(num.checked_mul(Tempo::UNITS_PER_BPM)? / den)
        });
        Self {
            provider,
            range,
            main,
        }
    }

    fn current_x100(&self, head: TimeUs) -> Option<u32> {
        let bpm = self.provider.bpm_at(head)?;
        readout(100 * u128::from(bpm.num()) / u128::from(bpm.den()))
    }
}

fn readout(n: u128) -> Option<u32> {
    u32::try_from(n)
        .ok()
        .filter(|&v| i64::from(v) <= i64::from(READOUT_MAX))
}

fn skew() -> i32 {
    #[cfg(test)]
    {
        SCORE_SKEW.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Ready,
    Play,
    Tail,
    FadeOut,
    Failed,
    Closing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::production) enum FrameKind {
    Play { round: usize, stage: Stage },
    Loading,
    Page,
}

impl FrameKind {
    pub(in crate::production) fn label(self) -> &'static str {
        match self {
            Self::Play { stage, .. } => match stage {
                Stage::Ready => "ready",
                Stage::Play => "play",
                Stage::Tail => "tail",
                Stage::FadeOut => "fadeout",
                Stage::Failed => "failed",
                Stage::Closing => "closing",
            },
            Self::Loading => "loading",
            Self::Page => "page",
        }
    }
}

pub(in crate::production) struct FrameTrace {
    pub(in crate::production) events: Vec<Event>,
    pub(in crate::production) now: TimeUs,
    pub(in crate::production) state_us: i64,
    pub(in crate::production) outs: Vec<i32>,
    pub(in crate::production) kind: FrameKind,
    pub(in crate::production) fields: Vec<i32>,
    pub(in crate::production) timers: Vec<i32>,
    pub(in crate::production) element_timer_ages: Vec<(u32, Option<i64>)>,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::production) struct RoundTrace {
    pub(in crate::production) ending_cut: bool,
}

pub struct ProductionRun {
    pub(in crate::production) recorded: Recorded,
    pub(in crate::production) frames: Vec<FrameTrace>,
    pub(in crate::production) timer_slots: BTreeMap<u16, usize>,
    pub(in crate::production) callbacks: usize,
    pub(in crate::production) structure: String,
    pub(in crate::production) slotted: Vec<bool>,
    pub(in crate::production) rounds: Vec<RoundTrace>,
    pub(in crate::production) loading_min_us: i64,
}

const LIMITS: AtlasLimits = AtlasLimits {
    max_side: 8_192,
    max_layers: 16,
    reserved_layers: 1,
};

fn readouts(fix_hispeed: u8, bpm_current_x100: Option<u32>) -> FrameReadouts {
    FrameReadouts {
        fix_hispeed,
        bpm_current_x100,
        covers: CoverSettings {
            cover: 0,
            lift: 0,
            hidden: 0,
            cover_enabled: true,
            lift_enabled: true,
            hidden_enabled: true,
            adjusting: false,
        },
        ..FrameReadouts::UNAVAILABLE
    }
}

fn loading_allowed(level: bool) -> Vec<bool> {
    (0..field::COUNT)
        .map(|slot| {
            let slot = u16::try_from(slot).unwrap_or(u16::MAX);
            slot == field::POINT
                || match loading_field(slot) {
                    Some(LoadingField::Live | LoadingField::Setting | LoadingField::Before) => true,
                    Some(LoadingField::Chosen) => {
                        level && matches!(slot, field::CHART_LEVEL | field::CHART_LEVEL_VALID)
                    }
                    _ => false,
                }
        })
        .collect()
}

fn page_allowed() -> Vec<bool> {
    (0..field::COUNT)
        .map(|slot| u16::try_from(slot).is_ok_and(|s| s == field::POINT))
        .collect()
}

#[expect(clippy::too_many_lines, reason = "one loop over the phases")]
pub fn record(
    skin: &Skin,
    recorded: Recorded,
    script: &Script,
    play_level: Option<i32>,
) -> Result<(ProductionRun, Vec<FrameInputs>), String> {
    let chart = script.chart();
    let tempo = ChartTempo::of(&chart);
    let preset = rules::tapestry();
    let gauges: Vec<GaugeDesc> = preset.gauges.iter().map(GaugeDesc::from_rule).collect();
    let survival = preset
        .gauges
        .iter()
        .position(|g| g.id == "survival")
        .unwrap_or(0);
    let uvs = skin
        .atlas(Variant::Lo, LIMITS, &|| false)
        .map_err(|e| format!("atlas: {e:?}"))?
        .into_parts()
        .1;
    let mut batch = QuadBatch::with_capacity(skin.quad_capacity(), skin.run_capacity());
    let view = LaneView {
        gain: Gain::new(8, 3),
        ..LaneView::NONE
    };
    let end = script.last_note();
    let declared = skin.play_ending();
    let ending = game::PlayEnding {
        finish_margin: declared.finish_margin,
        fadeout: declared.fadeout,
    };
    let mut frames = Vec::new();
    let mut inputs = Vec::new();
    let mut rounds = Vec::new();
    let mut clock = script.origin;
    let mut screen_origin: Option<i64> = None;
    let mut pages = 0;
    let mut slots = 0;
    let score: std::cell::Cell<Option<[i32; 3]>> = std::cell::Cell::new(None);
    trace::arm();
    let mut played = || -> Result<(), String> {
        for phase in &script.phases {
            match phase {
                Phase::Loading { len_us } => {
                    let mut loading = skin.prepare_loading(Side::Left);
                    let allowed = loading_allowed(play_level.is_some());
                    let since = TimeUs(clock);
                    screen_origin.get_or_insert(since.0);
                    let mut t = 0;
                    while t < *len_us {
                        let state_us = clock + t;
                        let frame = LoadingFrame {
                            app: skin_model::AppReadouts::LAUNCH,
                            now: TimeUs(state_us),
                            load: LoadState {
                                since,
                                percent: i32::try_from(t * 100 / len_us).unwrap_or(100),
                            },
                            target: [1_920, 1_080],
                            layout: &Layout::AUTHOR,
                            lanes: view,
                            covers: readouts(script.fix_hispeed, None).covers,
                            display_offset: TimeUs(0),
                            fix_hispeed: script.fix_hispeed,
                            readouts: skin_model::LoadingReadouts::UNAVAILABLE,
                            gauge: None,
                            play_level,
                            difficulty: None,
                            bga: None,
                            length: None,
                            remaining: None,
                            score: None,
                            autoplay: false,
                            turntable: 0,
                            lane_option: 0,
                        };
                        batch.clear();
                        skin.build_loading(&mut loading, &frame, &uvs, &mut batch)
                            .map_err(|e| format!("loading build at {state_us}: {e:?}"))?;
                        let element_timer_ages = element_timer_ages(&batch)
                            .map_err(|e| format!("loading build at {state_us}: {e}"))?;
                        let st = loading.state();
                        let mut fields =
                            st.fields.get(..field::COUNT).unwrap_or(st.fields).to_vec();
                        if let Some(p) = fields.get_mut(usize::from(field::POINT)) {
                            *p = 0;
                        }
                        inputs.push(FrameInputs::outside(
                            &fields,
                            allowed.clone(),
                            None,
                            state_us,
                        ));
                        frames.push(FrameTrace {
                            events: trace::take(),
                            now: TimeUs(state_us),
                            state_us,
                            outs: Vec::new(),
                            kind: FrameKind::Loading,
                            fields: Vec::new(),
                            timers: Vec::new(),
                            element_timer_ages,
                        });
                        t += STEP;
                    }
                    clock += len_us;
                }
                Phase::Page { len_us } => {
                    let fields = vec![0; field::COUNT];
                    let mut t = 0;
                    while t < *len_us {
                        let state_us = clock + t;
                        inputs.push(FrameInputs::outside(
                            &fields,
                            page_allowed(),
                            Some(pages),
                            state_us,
                        ));
                        frames.push(FrameTrace {
                            events: trace::take(),
                            now: TimeUs(state_us),
                            state_us,
                            outs: Vec::new(),
                            kind: FrameKind::Page,
                            fields: Vec::new(),
                            timers: Vec::new(),
                            element_timer_ages: Vec::new(),
                        });
                        t += STEP;
                    }
                    pages += 1;
                    clock += len_us;
                }
                Phase::Round(r) => {
                    let mut starts: Vec<rules::GaugeValue> =
                        gauges.iter().map(|g| g.start).collect();
                    if r.survival
                        && let Some(s) = starts.get_mut(survival)
                    {
                        *s = rules::GaugeValue::centi_percent(100);
                    }
                    let section = script.section(starts);
                    let shown = if r.survival { survival } else { 0 };
                    let ctx = PlayContext {
                        meta: ChartMetadata {
                            total: Some(game::song_total(
                                &chart,
                                chart.ln_mode_in_effect(bms_model::LnMode::Ln),
                            )),
                            ..ChartMetadata::UNKNOWN
                        },
                        autoplay: false,
                        gauges: &gauges,
                        attempt: if r.section {
                            Attempt::Section(&section)
                        } else {
                            Attempt::Full {
                                lead_in: TimeUs(0),
                                finish: game::finish_point(end),
                            }
                        },
                        empty_poor_breaks_combo: false,
                        empty_poor_counted: false,
                        scratch: Side::Left,
                        ln_mode: bms_model::LnMode::Ln,
                        last_note_end: end,
                        bpm_range: tempo.range,
                        bpm_whole_change: None,
                        play_level,
                        score: play_score(tempo.main),
                        bga_shown: true,
                        lane_option: 0,
                        lane_assist: skin_model::LaneAssist::OFF,
                        replay: false,
                    };
                    let mut play = skin
                        .prepare(&chart, &ctx)
                        .map_err(|e| format!("prepare: {e:?}"))?;
                    score.set(None);
                    let mut first = true;
                    let round = rounds.len();
                    let base = clock;
                    let screen_origin = *screen_origin
                        .get_or_insert(base - game::loading_minimum(skin.loadend()).0);
                    let targets = skin_model::attempt_targets(&chart, ctx.ln_mode, &ctx.attempt);
                    let fresh = skin_model::score_fields(
                        &eval::Tally::default(),
                        targets,
                        ctx.empty_poor_counted,
                    );
                    let judged = |t: &eval::Tally| {
                        if *t != eval::Tally::default() {
                            score.set(
                                skin_model::score_fields(t, targets, ctx.empty_poor_counted)
                                    .map(|[e, c, w]| [e.saturating_add(skew()), c, w]),
                            );
                        }
                    };
                    let (_, took, ending_cut) = r.play(
                        &chart,
                        &preset,
                        r.section.then_some(&section),
                        (end.0, shown, ending),
                        &judged,
                        |st| {
                            let now = st.now;
                            let state_us = base + st.rel_us;
                            let ready = now.0 < 0;
                            let playing = if r.section {
                                !ready && st.closing.is_none() && now <= end
                            } else {
                                now <= end
                            };
                            let frame = SkinFrame {
                                judgments: None,
                                app: skin_model::AppReadouts::LAUNCH,
                                state_us,
                                screen_us: state_us - screen_origin,
                                now,
                                display_offset: TimeUs(0),
                                tally: st.ev.tally(),
                                gauges: st.ev.gauges(),
                                gauge: shown,
                                effects: st.effects,
                                notes: st.ev.notes(),
                                offsets: skin_model::Offsets::NONE,
                                input: st.ev.input(),
                                complete: st.ev.is_complete(),
                                target: [1_920, 1_080],
                                layout: &Layout::AUTHOR,
                                turntable: 0,
                                lanes: view,
                                playing,
                                closing: st.closing,
                                fading: st.fading,
                                readouts: readouts(script.fix_hispeed, tempo.current_x100(now)),
                            };
                            batch.clear();
                            skin.build(&mut play, &frame, &uvs, &mut batch)
                                .map_err(|e| format!("build at {}: {e:?}", now.0))?;
                            let element_timer_ages = element_timer_ages(&batch)
                                .map_err(|e| format!("build at {}: {e}", now.0))?;
                            let s = play.state();
                            let fields = s.fields.get(..field::COUNT).unwrap_or(s.fields);
                            let outs = s.fields.get(field::COUNT..).unwrap_or_default().to_vec();
                            let want = score.get().or(fresh);
                            let own = [
                                field::EX_SCORE,
                                field::RATE_CURRENT_BP,
                                field::RATE_WHOLE_BP,
                            ]
                            .map(|f| fields.get(usize::from(f)).copied().unwrap_or(0));
                            if want != Some(own) {
                                return Err(format!(
                                    "score input {:?} differs from the frame's {own:?} at {}",
                                    score.get(),
                                    now.0
                                ));
                            }
                            inputs.push(
                                FrameInputs::new(fields, s.timers, state_us)
                                    .with_score(score.get())
                                    .starting_round(std::mem::take(&mut first)),
                            );
                            let stage = match (st.closing, ready) {
                                (Some(_), _) if r.end == End::Fail => Stage::Failed,
                                (Some(_), _) => Stage::Closing,
                                (None, _) if st.fading.is_some() => Stage::FadeOut,
                                (None, true) => Stage::Ready,
                                (None, false) if now > end => Stage::Tail,
                                (None, false) => Stage::Play,
                            };
                            frames.push(FrameTrace {
                                events: trace::take(),
                                now,
                                state_us,
                                outs,
                                kind: FrameKind::Play { round, stage },
                                fields: fields.to_vec(),
                                timers: s.timers.to_vec(),
                                element_timer_ages,
                            });
                            Ok(())
                        },
                    )?;
                    rounds.push(RoundTrace { ending_cut });
                    slots = play.state().timers.len();
                    clock = base + took;
                }
            }
        }
        Ok(())
    };
    let played = played();
    trace::disarm();
    played?;
    let mut timers: Vec<u16> = last_records(&recorded)
        .values()
        .filter(|o| o.field == "timer")
        .filter_map(|o| o.program)
        .collect();
    timers.sort_unstable();
    timers.dedup();
    let base = slots.saturating_sub(timers.len());
    let timer_slots = timers
        .into_iter()
        .enumerate()
        .map(|(i, k)| (k, base + i))
        .collect();
    Ok((
        ProductionRun {
            recorded,
            frames,
            timer_slots,
            callbacks: skin.program_callbacks(),
            structure: skin.program_structure(),
            slotted: skin.program_slotted(),
            rounds,
            loading_min_us: game::loading_minimum(skin.loadend()).0,
        },
        inputs,
    ))
}

fn element_timer_ages(batch: &QuadBatch) -> Result<Vec<(u32, Option<i64>)>, String> {
    if batch.observations_dropped() > 0 {
        return Err(format!(
            "{} element observations dropped",
            batch.observations_dropped()
        ));
    }
    Ok(batch
        .observations()
        .iter()
        .map(|o| (o.element, o.age.map(|t| t.0)))
        .collect())
}

type Identity = (Option<usize>, &'static str, u32, u32);

fn last_records(r: &Recorded) -> BTreeMap<Identity, &skin_beatoraja::lua::replay::Occurrence> {
    let mut out = BTreeMap::new();
    for o in &r.occurrences {
        out.insert((o.destination, o.field, o.index, o.node), o);
    }
    out
}

impl ProductionRun {
    pub fn same_import(&self, other: &Recorded, structure: &str) -> bool {
        self.recorded.occurrences == other.occurrences && self.structure == structure
    }
}
