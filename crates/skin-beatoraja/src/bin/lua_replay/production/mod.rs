//! The production run: the production import's skin built frame by frame
//! with `Skin::build`, the program's trace recorded (design.md "beatoraja
//! Lua Skins", the reference executor; s7-06e-design.md §3.1, §3.5).
//!
//! [`ProductionRun`] owns the skin, the play and the trace; nothing
//! outside this module and its child [`compare`] can read them. The
//! reference gets only the frames' inputs ([`FrameInputs`]).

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
    /// A test's offset of the score input's EX score: a wrong model of
    /// the source's score data, which the record loop must refuse.
    pub static SCORE_SKEW: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    /// A test's best and target for the play: the score figures read
    /// non-zero values, where a run has neither.
    pub static SCORE_BASIS: std::cell::Cell<Option<(u32, u32)>> =
        const { std::cell::Cell::new(None) };
}

/// The play's best and target, a test's ([`SCORE_BASIS`]), else none,
/// with the whole chart's MAIN tempo `main`.
fn play_score(main: Option<Tempo>) -> skin_model::PlayScore<'static> {
    #[cfg(test)]
    if let Some((best, target)) = SCORE_BASIS.with(std::cell::Cell::get) {
        return skin_model::PlayScore {
            basis: skin_model::ScoreBasis {
                best,
                best_known: true,
                target,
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

/// The script's chart's tempo readouts, prepared as the player prepares
/// them for a real chart: the attempt's tempo provider over the chart as
/// loaded (at 1×, so a playback tempo is the original one), the original
/// BPM range as `player`'s `attempt_context::bpm_range` takes it from the
/// timeline's extrema, and the whole chart's MAIN from `game`'s references
/// over the whole chart. The references are all or nothing: a chart whose
/// fine tempo makes any of them inexact leaves this MAIN unknown, where
/// the player computes MAIN on its own and may know it. The scripts'
/// charts use whole millibpm tempos, so for them the two agree.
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
        // MAIN's exact ratio back to the tempo it came from: its
        // denominator divides 10^18, so the units are exact.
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

    /// The current tempo at the display head `head` in floored
    /// hundredths of a BPM, at most [`READOUT_MAX`], as
    /// `render::presentation` projects the provider's tempo there.
    fn current_x100(&self, head: TimeUs) -> Option<u32> {
        let bpm = self.provider.bpm_at(head)?;
        readout(100 * u128::from(bpm.num()) / u128::from(bpm.den()))
    }
}

/// `n` as a readout, if it is at most [`READOUT_MAX`].
fn readout(n: u128) -> Option<u32> {
    u32::try_from(n)
        .ok()
        .filter(|&v| i64::from(v) <= i64::from(READOUT_MAX))
}

/// The score input's EX-score offset: a test's, else 0.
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

/// Where a play frame stands in its round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Ready,
    RearmedReady,
    Play,
    Tail,
    /// A full play's fade-out, after its tail's hold.
    FadeOut,
    Failed,
    Closing,
}

/// What a frame is: a play frame of a round, or a frame production
/// builds no play frame for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::production) enum FrameKind {
    Play { round: usize, stage: Stage },
    Loading,
    Page,
}

impl FrameKind {
    /// The label a report counts the frame under.
    pub(in crate::production) fn label(self) -> &'static str {
        match self {
            Self::Play { stage, .. } => match stage {
                Stage::Ready => "ready",
                Stage::RearmedReady => "rearmed ready",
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

/// One frame's trace. Its fields, and [`ProductionRun`]'s, are
/// `pub(in crate::production)`: readable here and in [`compare`] only, as
/// `cargo xtask check-arch`'s privacy harness checks.
pub(in crate::production) struct FrameTrace {
    pub(in crate::production) events: Vec<Event>,
    pub(in crate::production) now: TimeUs,
    pub(in crate::production) state_us: i64,
    /// The program's output cells after the build: callback `k`'s value
    /// at `2k`, whether it gave one at `2k + 1`, as expressions read them.
    pub(in crate::production) outs: Vec<i32>,
    pub(in crate::production) kind: FrameKind,
    /// The play schema's fields and the timers' ms the frame's expressions
    /// read (empty off play).
    pub(in crate::production) fields: Vec<i32>,
    pub(in crate::production) timers: Vec<i32>,
    /// Each element's observation of the frame's draw: its index and its
    /// timer's age when the draw reached its track, whether or not the
    /// track gave a sample, `None` while the timer is off or when the draw
    /// stopped before the track (none on a page).
    pub(in crate::production) element_timer_ages: Vec<(u32, Option<i64>)>,
}

/// One round as production played it.
#[derive(Clone, Copy, Debug)]
pub(in crate::production) struct RoundTrace {
    /// Its replayed ending was cut ([`crate::script::ENDING_SPAN`]).
    pub(in crate::production) ending_cut: bool,
}

/// What production did, owned and unreadable outside this module.
pub struct ProductionRun {
    pub(in crate::production) recorded: Recorded,
    pub(in crate::production) frames: Vec<FrameTrace>,
    /// Each timer callback's timer slot.
    pub(in crate::production) timer_slots: BTreeMap<u16, usize>,
    /// The program's callbacks.
    pub(in crate::production) callbacks: usize,
    /// The program's structure ([`skin_model::Skin::program_structure`]).
    pub(in crate::production) structure: String,
    /// Per callback, whether it loads or stores a slot.
    pub(in crate::production) slotted: Vec<bool>,
    pub(in crate::production) rounds: Vec<RoundTrace>,
    /// The skin's loading minimum, µs ([`game::loading_minimum`]).
    pub(in crate::production) loading_min_us: i64,
}

const LIMITS: AtlasLimits = AtlasLimits {
    max_side: 8_192,
    max_layers: 16,
    reserved_layers: 1,
};

/// The readouts of a frame: every cover on at 0, the script's hi-speed
/// fix, the chart's current tempo `bpm_current_x100`, nothing else known.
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

/// The fields a loading frame's host answers (s7-06e-2-design.md §5):
/// those loading gives with no gauge descriptor and only the chosen
/// chart's play level (when known), and the point, 0 there as the
/// source's fresh score data holds it.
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

/// The fields a page frame's host answers: the point only, 0 there as the
/// next round's fresh score data holds it.
fn page_allowed() -> Vec<bool> {
    (0..field::COUNT)
        .map(|slot| u16::try_from(slot).is_ok_and(|s| s == field::POINT))
        .collect()
}

/// Plays `script` over `skin`, as production imported it, recording
/// each frame: the run and the frames' inputs. Each round is prepared
/// fresh, as every attempt is, and its first frame's inputs start a fresh
/// reference ([`FrameInputs::starts_round`]).
///
/// # Errors
///
/// The atlas, a preparation, a frame's build or the evaluator failing.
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
    // The play state's screen origin on the state clock, as the player
    // resolves it: the first loading phase's `since`, kept over later
    // loading phases and rounds; with none, its first round anchors it the
    // skin's loading minimum before READY opens.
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
                        // The chart's gauge total, which a play text's
                        // fold and the reference's number 368 read.
                        meta: ChartMetadata {
                            total: Some(game::song_total(&chart)),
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
                        ln_default: rules::LnMode::Ln,
                        last_note_end: end,
                        bpm_range: tempo.range,
                        bpm_whole_change: None,
                        play_level,
                        score: play_score(tempo.main),
                        bga_shown: true,
                        lane_option: 0,
                    };
                    let mut play = skin
                        .prepare(&chart, &ctx)
                        .map_err(|e| format!("prepare: {e:?}"))?;
                    // Each round's score data starts afresh, as its
                    // reference's does.
                    score.set(None);
                    let mut first = true;
                    let round = rounds.len();
                    let mut rearmed = false;
                    let base = clock;
                    // READY opens at the round's first frame, `base`.
                    let screen_origin = *screen_origin
                        .get_or_insert(base - game::loading_minimum(skin.loadend()).0);
                    let targets = skin_model::attempt_targets(&chart, &ctx.attempt);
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
                            if st.rearmed && !rearmed {
                                play.rearm();
                                rearmed = true;
                            }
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
                                // The display offset is 0: the head is now.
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
                            // The score input is the round's score data:
                            // on every play frame production's score fields
                            // must be it, and before the round's first
                            // judgment the round's own for no judgment;
                            // else the harness's model or production's
                            // fresh round is wrong.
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
                            let stage = match (st.closing, ready, st.rearmed) {
                                (Some(_), _, _) if r.end == End::Fail => Stage::Failed,
                                (Some(_), _, _) => Stage::Closing,
                                (None, _, _) if st.fading.is_some() => Stage::FadeOut,
                                (None, true, false) => Stage::Ready,
                                (None, true, true) => Stage::RearmedReady,
                                (None, false, _) if now > end => Stage::Tail,
                                (None, false, _) => Stage::Play,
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

/// Each element's timer age in `batch`'s frame
/// ([`FrameTrace::element_timer_ages`]); an error when the batch had no room for
/// one.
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

/// An occurrence's identity: its destination, consumer, `op` index and
/// node (s7-06e-1-r1-tables.md, A).
type Identity = (Option<usize>, &'static str, u32, u32);

/// Each occurrence's last record: a later record supersedes an earlier
/// one of the same occurrence only.
fn last_records(r: &Recorded) -> BTreeMap<Identity, &skin_beatoraja::lua::replay::Occurrence> {
    let mut out = BTreeMap::new();
    for o in &r.occurrences {
        out.insert((o.destination, o.field, o.index, o.node), o);
    }
    out
}

impl ProductionRun {
    /// Whether the reference import is production's: the same
    /// occurrence records and the same program structure.
    pub fn same_import(&self, other: &Recorded, structure: &str) -> bool {
        self.recorded.occurrences == other.occurrences && self.structure == structure
    }
}
