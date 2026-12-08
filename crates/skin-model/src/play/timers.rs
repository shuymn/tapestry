#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

use bms_model::{BEAT, DOMAIN, Lane, Tempo, TimeUs};
use eval::Tally;
use rules::GaugeValue;

use super::schema::{
    COVER_PERMILLE, DIFFICULTY_MAX, FIX_HISPEED_MAX, FPS_MAX, GAUGE_PERMILLE, Grade,
    JUDGE_CLASS_MAX, LaneTimer, MAX_COUNT, NATIVE_TARGET_MAX, PROGRESS_FULL, RANK_TWENTY_SEVENTHS,
    RATE_BASIS_POINTS, READOUT_MAX, READOUT_MAX_U32, YEAR_MAX, field, lane_timer, timer,
};
use super::{
    AppReadouts, BpmRange, BuildError, ChartMetadata, CoverSettings, DurationRatio, FrameReadouts,
    NativeValues, Play, RoundedDuration, SkinFrame,
};
use crate::chart_image::ChartImage;
use crate::expr::{Program, State, TIMER_OFF};
use crate::present::{Clock, Io, Present};
use crate::selection::Ratio;
use crate::widget::gauge::GaugeLook;
use crate::widget::lanes::LaneView;

const GAUGE_UNIT: i64 = GaugeValue::FULL.0 / GAUGE_PERMILLE as i64;

fn field_of(v: u32) -> i32 {
    i32::try_from(v).unwrap_or(0)
}

const _: () =
    assert!(field::DURATION_VARIANTS as usize + 3 * 8 == field::NATIVE_HISPEED_X100 as usize);

fn count(v: u32) -> i32 {
    i32::try_from(v).map_or(MAX_COUNT, |v| v.min(MAX_COUNT))
}

fn judged_targets(tally: &Tally, empty_poor_counted: bool) -> Option<u64> {
    let c = &tally.counts;
    let poor = if empty_poor_counted {
        c.poor.checked_sub(tally.empty_poor)?
    } else {
        c.poor
    };
    Some(
        u64::from(c.perfect)
            + u64::from(c.great)
            + u64::from(c.good)
            + u64::from(c.bad)
            + u64::from(poor),
    )
}

fn point(t: &Tally, targets: u32) -> i32 {
    let n = u64::from(targets);
    if n == 0 {
        return 0;
    }
    let c = &t.counts;
    let sum =
        150_000 * u64::from(c.perfect) + 100_000 * u64::from(c.great) + 20_000 * u64::from(c.good);
    let point = sum / n + 50_000 * u64::from(t.max_combo) / n;
    i32::try_from(point).unwrap_or(i32::MAX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Scores {
    point: i32,
    ex_score: i32,
    rate_current_bp: i32,
    rate_whole_bp: i32,
}

fn scores(t: &Tally, targets: u32, judged: u64) -> Scores {
    Scores {
        point: point(t, targets),
        ex_score: count(t.ex_score),
        rate_current_bp: rate_bp(t.ex_score, judged),
        rate_whole_bp: rate_bp(t.ex_score, u64::from(targets)),
    }
}

#[cfg(feature = "dev-tools")]
#[must_use]
pub fn score_fields(t: &Tally, targets: u32, empty_poor_counted: bool) -> Option<[i32; 3]> {
    let s = scores(t, targets, judged_targets(t, empty_poor_counted)?);
    Some([s.ex_score, s.rate_current_bp, s.rate_whole_bp])
}

fn rate_bp(ex: u32, targets: u64) -> i32 {
    let bp = u64::from(RATE_BASIS_POINTS.unsigned_abs());
    let Some(den) = targets.checked_mul(2).filter(|&d| d > 0) else {
        return RATE_BASIS_POINTS;
    };
    let rate = bp.saturating_mul(u64::from(ex)) / den;
    i32::try_from(rate).unwrap_or(i32::MAX)
}

const RATIO_ZERO: Ratio = Ratio {
    numerator: 0,
    denominator: 1,
};
const RATIO_ONE: Ratio = Ratio {
    numerator: 1,
    denominator: 1,
};

pub(crate) const SCORE_FIELDS: usize = (field::DISPLAY_OFFSET_MS - field::BEST_EX) as usize;

fn paced(x: u32, p: u64, n: u64) -> u64 {
    let Some(q) = (u128::from(x) * u128::from(p)).checked_div(u128::from(n)) else {
        return 0;
    };
    u64::try_from(q).unwrap_or(u64::MAX)
}

fn exact_rate(x: u64, n: u64, scale: u32) -> i32 {
    let den = u128::from(n) * 2;
    let q = (u128::from(scale) * u128::from(x))
        .checked_div(den)
        .unwrap_or(0);
    i32::try_from(q).unwrap_or(i32::MAX)
}

fn paced_best(best: u32, pace: Option<&[u32]>, p: u64, n: u64) -> u64 {
    pace.and_then(|s| s.get(usize::try_from(p).ok()?))
        .map_or_else(|| paced(best, p, n), |&g| u64::from(g))
}

fn difference(ex: u32, paced: u64) -> i32 {
    let d = i128::from(ex) - i128::from(paced);
    let max = i128::from(MAX_COUNT);
    i32::try_from(d.clamp(-max, max)).unwrap_or(0)
}

fn over_chart(x: u64, n: u64) -> Ratio {
    Ratio::new(x, n.saturating_mul(2)).unwrap_or(RATIO_ZERO)
}

fn at_least(ex: u32, i: u32, d: u64) -> bool {
    27 * u128::from(ex) >= 2 * u128::from(i) * u128::from(d)
}

#[derive(Clone, Copy)]
pub(crate) struct ScoreInputs<'a> {
    pub(crate) ex: u32,
    pub(crate) judged: u64,
    pub(crate) targets: u64,
    pub(crate) updated: bool,
    pub(crate) best: u32,
    pub(crate) pace: Option<&'a [u32]>,
    pub(crate) target: u32,
    pub(crate) random: bool,
}

pub(crate) fn score_figures(s: ScoreInputs<'_>) -> [i32; SCORE_FIELDS] {
    let ScoreInputs {
        ex,
        judged: p,
        targets: n,
        updated,
        best,
        pace,
        target,
        random,
    } = s;
    let live = updated && n > 0;
    let current_at = |r: u32| p == 0 || at_least(ex, r, p);
    let above = std::iter::once(None).chain(RANK_TWENTY_SEVENTHS.map(Some));
    let current = RANK_TWENTY_SEVENTHS
        .into_iter()
        .zip(above)
        .map(|(lo, hi)| i32::from(live && current_at(lo) && !hi.is_some_and(current_at)));
    let whole = RANK_TWENTY_SEVENTHS
        .into_iter()
        .map(|lo| i32::from(live && at_least(ex, lo, n)));
    let bp = RATE_BASIS_POINTS.unsigned_abs();
    let head = [
        count(best),
        count(target),
        difference(ex, paced_best(best, pace, p, n)),
        difference(ex, paced(target, p, n)),
        exact_rate(u64::from(best), n, bp),
        exact_rate(u64::from(target), n, bp),
        i32::from(!random),
        if random {
            0
        } else {
            exact_rate(u64::from(best), n, 1_000_000)
        },
        i32::from(updated && ex >= best),
        i32::from(updated && ex >= target),
    ];
    let mut out = [0; SCORE_FIELDS];
    for (slot, v) in out
        .iter_mut()
        .zip(head.into_iter().chain(current).chain(whole))
    {
        *slot = v;
    }
    out
}

pub(crate) fn score_ratios(s: ScoreInputs<'_>) -> [Option<Ratio>; 6] {
    let ScoreInputs {
        ex,
        judged: p,
        targets: n,
        updated,
        best,
        pace,
        target,
        random,
    } = s;
    let judged = match (updated, p) {
        (false, _) => RATIO_ZERO,
        (true, 0) => RATIO_ONE,
        (true, p) => over_chart(u64::from(ex), p),
    };
    let compared = |r: Ratio| (!random).then_some(r);
    [
        Some(over_chart(u64::from(ex), n)),
        Some(judged),
        compared(over_chart(paced_best(best, pace, p, n), n)),
        compared(over_chart(u64::from(best), n)),
        Some(over_chart(paced(target, p, n), n)),
        Some(over_chart(u64::from(target), n)),
    ]
}

#[derive(Clone, Copy)]
struct Readouts {
    speed: SpeedFields,
    native: NativeValues,
    bpm_change: i32,
    bpm_change_valid: i32,
    level: i32,
    level_valid: i32,
    remaining_s: i32,
    elapsed_s: i32,
    progress_ppm: i32,
    covers: Covers,
    settings: [i32; 2],
    app: [i32; APP_FIELDS],
}

#[derive(Clone, Copy)]
pub(crate) struct SpeedFields {
    pub(crate) bpm_current: i32,
    pub(crate) bpm_current_valid: i32,
    pub(crate) bpm_min: i32,
    pub(crate) bpm_max: i32,
    pub(crate) bpm_range_valid: i32,
    pub(crate) hispeed: i32,
    pub(crate) hispeed_valid: i32,
    pub(crate) duration_ms: i32,
    pub(crate) green: i32,
    pub(crate) duration_valid: i32,
    pub(crate) variants: [[i32; 3]; 8],
}

pub(crate) fn speed_fields(
    bpm_current_x100: Option<u32>,
    bpm_range: Option<BpmRange>,
    hispeed_x100: Option<u32>,
    duration: Option<DurationRatio>,
    duration_variants: &[Option<DurationRatio>; 8],
) -> Option<SpeedFields> {
    let (bpm_current, bpm_current_valid) = readout(bpm_current_x100)?;
    let (hispeed, hispeed_valid) = readout(hispeed_x100)?;
    let (duration_ms, duration_valid) = match duration {
        None => (0, 0),
        Some(d) => (round_duration(d)?, 1),
    };
    let green = i32::try_from(i64::from(duration_ms) * 3 / 5).ok()?;
    let mut variants = [[0; 3]; 8];
    for (fields, v) in variants.iter_mut().zip(duration_variants) {
        let rounded = match v {
            None => None,
            Some(d) => Some(round(*d)?),
        };
        *fields = duration_fields(rounded);
    }
    let (bpm_min, bpm_max, bpm_range_valid) = match bpm_range {
        None => (0, 0, 0),
        Some(b) if b.min_x100 <= b.max_x100 && b.max_x100 <= READOUT_MAX_U32 => (
            i32::try_from(b.min_x100).ok()?,
            i32::try_from(b.max_x100).ok()?,
            1,
        ),
        Some(_) => return None,
    };
    Some(SpeedFields {
        bpm_current,
        bpm_current_valid,
        bpm_min,
        bpm_max,
        bpm_range_valid,
        hispeed,
        hispeed_valid,
        duration_ms,
        green,
        duration_valid,
        variants,
    })
}

pub(crate) fn gauge_permille(v: GaugeValue) -> i32 {
    let permille = (v.0 / GAUGE_UNIT).clamp(0, i64::from(GAUGE_PERMILLE));
    i32::try_from(permille).unwrap_or(0)
}

#[derive(Clone, Copy)]
pub(crate) struct Covers {
    pub(crate) cover: i32,
    pub(crate) lift: i32,
    pub(crate) hidden: i32,
    pub(crate) absolute: i32,
    pub(crate) cover_enabled: i32,
    pub(crate) lift_enabled: i32,
    pub(crate) hidden_enabled: i32,
    pub(crate) adjusting: i32,
}

pub(crate) fn covers(lanes: &LaneView, c: &CoverSettings) -> Option<Covers> {
    let max = COVER_PERMILLE.unsigned_abs();
    if [c.cover, c.lift, c.hidden]
        .into_iter()
        .any(|v| u32::from(v) > max)
    {
        return None;
    }
    let effective = |on: bool, v: u16| if on { v } else { 0 };
    let full = u16::try_from(max).ok()?;
    if lanes.cover.min(full) != effective(c.cover_enabled, c.cover)
        || lanes.lift.min(full) != effective(c.lift_enabled, c.lift)
        || lanes.hidden.min(full) != effective(c.hidden_enabled, c.hidden)
    {
        return None;
    }
    Some(Covers {
        cover: i32::from(c.cover),
        lift: i32::from(c.lift),
        hidden: i32::from(c.hidden),
        absolute: i32::from(over_lane(lanes.lift, c.cover)),
        cover_enabled: i32::from(c.cover_enabled),
        lift_enabled: i32::from(c.lift_enabled),
        hidden_enabled: i32::from(c.hidden_enabled),
        adjusting: i32::from(c.adjusting),
    })
}

fn over_lane(lift: u16, v: u16) -> u16 {
    let left = 1_000 - u32::from(lift.min(1_000));
    u16::try_from(left * u32::from(v) / 1_000).unwrap_or(0)
}

pub(crate) fn read_timers(
    now: TimeUs,
    fields: &[i32],
    starts: &mut [Option<TimeUs>],
    ms: &mut [i32],
    whens: &[Program],
    admit: impl Fn(usize) -> bool,
) {
    read_screen_timers(
        usize::from(timer::BUILTIN),
        now,
        fields,
        starts,
        ms,
        whens,
        admit,
    );
}

pub(crate) fn read_screen_timers(
    builtin: usize,
    now: TimeUs,
    fields: &[i32],
    starts: &mut [Option<TimeUs>],
    ms: &mut [i32],
    whens: &[Program],
    admit: impl Fn(usize) -> bool,
) {
    for (ms, start) in ms.iter_mut().zip(starts.iter()).take(builtin) {
        *ms = reading(now, *start);
    }
    let (Some((builtin_ms, when_ms)), Some(when_starts)) =
        (ms.split_at_mut_checked(builtin), starts.get_mut(builtin..))
    else {
        return;
    };
    let state = State {
        fields,
        timers: builtin_ms,
    };
    for (i, ((program, start), ms)) in whens
        .iter()
        .zip(when_starts.iter_mut())
        .zip(when_ms.iter_mut())
        .enumerate()
    {
        if !admit(i) || !program.eval_bool(&state) {
            *start = None;
        } else if start.is_none() {
            *start = Some(now);
        }
        *ms = reading(now, *start);
    }
}

fn readout(v: Option<u32>) -> Option<(i32, i32)> {
    match v {
        None => Some((0, 0)),
        Some(v) if v <= READOUT_MAX_U32 => Some((i32::try_from(v).ok()?, 1)),
        Some(_) => None,
    }
}

pub(crate) const fn level_fields(level: Option<i32>) -> (i32, i32) {
    match level {
        Some(l) if l != i32::MIN && l != i32::MAX => (l, 1),
        _ => (0, 0),
    }
}

pub(crate) fn settings_fields(display_offset: TimeUs, fix_hispeed: u8) -> Option<[i32; 2]> {
    let fix = i32::from(fix_hispeed);
    if fix > FIX_HISPEED_MAX {
        return None;
    }
    let ms = display_offset.0 / 1_000;
    let ms = i32::try_from(ms.clamp(-i64::from(READOUT_MAX), i64::from(READOUT_MAX))).ok()?;
    Some([ms, fix])
}

pub(crate) const APP_FIELDS: usize = (field::APP_UPTIME_S - field::APP_FPS + 1) as usize;

const HOUR_US: i64 = 3_600_000_000;
const MINUTE_US: i64 = 60_000_000;
const SECOND_US: i64 = 1_000_000;

pub(crate) fn app_fields(app: &AppReadouts) -> Option<[i32; APP_FIELDS]> {
    let t = &app.local;
    let fps = i32::from(app.fps);
    let ok = fps <= FPS_MAX
        && app.uptime_us >= 0
        && i32::from(t.year) <= YEAR_MAX
        && (1..=12).contains(&t.month)
        && (1..=31).contains(&t.day)
        && t.hour <= 23
        && t.minute <= 59
        && t.second <= 59;
    if !ok {
        return None;
    }
    let u = app.uptime_us;
    Some([
        fps,
        i32::from(t.year),
        i32::from(t.month),
        i32::from(t.day),
        i32::from(t.hour),
        i32::from(t.minute),
        i32::from(t.second),
        i32::try_from(u / HOUR_US).unwrap_or(i32::MAX),
        i32::try_from(u / MINUTE_US % 60).ok()?,
        i32::try_from(u / SECOND_US % 60).ok()?,
    ])
}

pub(crate) fn main_bpm_fields(main: Option<Tempo>) -> [i32; 2] {
    main.and_then(|t| i32::try_from(t.units() / Tempo::UNITS_PER_BPM).ok())
        .filter(|&bpm| bpm <= READOUT_MAX)
        .map_or([0, 0], |bpm| [bpm, 1])
}

pub(crate) fn length_ms(length: TimeUs) -> i32 {
    i32::try_from(length.0.max(0) / 1_000).unwrap_or(i32::MAX)
}

pub(crate) fn remaining_s(length: TimeUs) -> i32 {
    seconds(i128::from(length.0), true)
}

pub(crate) fn chart_notes(whole: u32) -> i32 {
    count(whole)
}

pub(crate) const CHART_FIELDS: usize = 8;

pub(crate) const fn chart_fields(meta: ChartMetadata) -> [i32; CHART_FIELDS] {
    const fn known(v: Option<i32>, max: i32) -> [i32; 2] {
        match v {
            Some(v) if v >= 0 && v <= max => [v, 1],
            _ => [0, 0],
        }
    }
    const fn small(v: Option<u8>) -> Option<i32> {
        match v {
            Some(v) => Some(v as i32),
            None => None,
        }
    }
    let [difficulty, difficulty_valid] = known(small(meta.difficulty), DIFFICULTY_MAX);
    let [total, total_valid] = known(meta.total, READOUT_MAX);
    let [class, class_valid] = known(small(meta.judge_class), JUDGE_CLASS_MAX);
    let [bga, bga_valid] = match meta.bga {
        Some(b) => [b as i32, 1],
        None => [0, 0],
    };
    [
        difficulty,
        difficulty_valid,
        total,
        total_valid,
        bga,
        bga_valid,
        class,
        class_valid,
    ]
}

fn round_duration(d: DurationRatio) -> Option<i32> {
    let (n, den) = (d.numerator, d.denominator);
    let q = n.checked_div(den)?;
    let r = n.checked_rem(den)?;
    let q = if r >= den / 2 + den % 2 { q + 1 } else { q };
    u32::try_from(q)
        .ok()
        .filter(|&q| q <= READOUT_MAX_U32)
        .and_then(|q| i32::try_from(q).ok())
}

pub(crate) fn green_half_up(n: u128, d: u128) -> Option<u128> {
    let q = n.checked_div(d)?;
    let r = n.checked_rem(d)?;
    let add = |a: u128, b: u128| {
        if a >= d - b {
            (a - (d - b), 1)
        } else {
            (a + b, 0)
        }
    };
    let (two, m1) = add(r, r);
    let (rest, m2) = add(two, r);
    let a = q.checked_mul(3)?.checked_add(m1 + m2)?;
    let b = a.checked_mul(2)?.checked_add(5)?;
    let carry = b % 10 == 9 && rest >= d - rest;
    Some(b / 10 + u128::from(carry))
}

fn round(d: DurationRatio) -> Option<RoundedDuration> {
    let ms = round_duration(d)?;
    let green = green_half_up(d.numerator, d.denominator)?;
    let green = u32::try_from(green)
        .ok()
        .filter(|&g| g <= READOUT_MAX_U32)?;
    Some(RoundedDuration {
        ms: ms.unsigned_abs(),
        green,
    })
}

fn duration_fields(d: Option<RoundedDuration>) -> [i32; 3] {
    d.map_or([0, 0, 0], |d| [field_of(d.ms), field_of(d.green), 1])
}

pub fn native_values(lanes: &LaneView, r: &FrameReadouts) -> Result<NativeValues, BuildError> {
    let max = COVER_PERMILLE.unsigned_abs();
    let c = &r.covers;
    if [c.cover, c.lift, c.hidden]
        .into_iter()
        .any(|v| u32::from(v) > max)
    {
        return Err(BuildError::InvalidReadouts);
    }
    let n = &r.native;
    let target_ok = |g: u32| n.floating && (1..=NATIVE_TARGET_MAX.unsigned_abs()).contains(&g);
    if n.target_green.is_some_and(|g| !target_ok(g)) {
        return Err(BuildError::InvalidReadouts);
    }
    let duration = n
        .duration
        .map(|d| round(d).ok_or(BuildError::InvalidReadouts))
        .transpose()?;

    let hispeed_x100 = lanes.gain.and_then(|g| {
        let (num, den) = (u128::from(g.num()), u128::from(g.den()));
        u32::try_from((200 * num + den) / (2 * den)).ok()
    });
    let white = |v: u16| over_lane(lanes.lift, v);
    Ok(NativeValues {
        hispeed_x100,
        duration,
        target_green: n.target_green,
        sudden_white: white(c.cover),
        lift_white: c.lift,
        hidden_white: white(c.hidden),
        floating: n.floating,
    })
}

fn seconds(us: i128, up: bool) -> i32 {
    let us = us.max(0);
    let s = us / 1_000_000 + i128::from(up && us % 1_000_000 != 0);
    i32::try_from(s).unwrap_or(i32::MAX)
}

fn progress_ppm(now: i128, start: i128, end: i128) -> i32 {
    if now < start {
        return 0;
    }
    if now >= end {
        return PROGRESS_FULL;
    }
    let full = i128::from(PROGRESS_FULL);
    i32::try_from((now - start) * full / (end - start)).unwrap_or(PROGRESS_FULL)
}

fn reading(now: TimeUs, start: Option<TimeUs>) -> i32 {
    start.map_or(TIMER_OFF, |s| {
        i32::try_from(elapsed_us(now, s) / 1_000).unwrap_or(i32::MAX)
    })
}

pub(crate) fn elapsed_us(now: TimeUs, start: TimeUs) -> i64 {
    now.0.saturating_sub(start.0).max(0)
}

impl Play {
    pub(crate) fn check(&self) -> Result<(), BuildError> {
        self.poisoned.map_or(Ok(()), Err)
    }

    fn refuse(&mut self, e: BuildError) -> Result<(), BuildError> {
        self.poisoned = Some(e);
        Err(e)
    }

    fn readouts(&self, frame: &SkinFrame<'_>) -> Option<Readouts> {
        let r = &frame.readouts;
        let covers = covers(&frame.lanes, &r.covers)?;
        let speed = speed_fields(
            r.bpm_current_x100,
            self.bpm_range,
            r.hispeed_x100,
            r.duration,
            &r.duration_variants,
        )?;
        let native = native_values(&frame.lanes, r).ok()?;
        let settings = settings_fields(frame.display_offset, r.fix_hispeed)?;
        let app = app_fields(&frame.app)?;
        let (level, level_valid) = level_fields(self.play_level);
        let now = i128::from(frame.now.0);
        let start = i128::from(self.play_at.0);
        let end = i128::from(self.readout_end.0);
        Some(Readouts {
            speed,
            native,
            bpm_change: i32::from(self.bpm_whole_change == Some(true)),
            bpm_change_valid: i32::from(self.bpm_whole_change.is_some()),
            level,
            level_valid,
            remaining_s: seconds(end - now.max(start), true),
            elapsed_s: seconds(now - start, false),
            progress_ppm: progress_ppm(now, start, end),
            covers,
            settings,
            app,
        })
    }

    pub(crate) fn fill(
        &mut self,
        frame: &SkinFrame<'_>,
        whens: &[Program],
        present: Option<&Present>,
    ) -> Result<(), BuildError> {
        self.check()?;
        let Some(judged) = judged_targets(frame.tally, self.empty_poor_counted) else {
            return self.refuse(BuildError::InconsistentTally);
        };
        let Some(readouts) = self.readouts(frame) else {
            return self.refuse(BuildError::InvalidReadouts);
        };
        for ev in frame.effects {
            self.reducer.apply(ev);
        }
        self.bga_show = self.bga.show(frame.now, self.reducer.miss);
        self.read_offsets(frame.offsets);
        self.take_holds(frame.notes, frame.now);
        // Source: SF-029
        let display = frame.now.0.saturating_add(frame.display_offset.0);
        self.display = self.playhead.position_at(TimeUs(display));
        self.line_time = TimeUs(frame.now.0.max(0).saturating_add(frame.display_offset.0));
        self.lanes = if frame.now.0 < 0 {
            self.playhead.lane_position(frame.now, frame.display_offset)
        } else {
            self.display
        };
        self.fill_fields(frame, judged, &readouts);
        self.fill_builtin(frame);
        read_timers(
            frame.now,
            &self.fields,
            &mut self.starts,
            &mut self.ms,
            whens,
            |_| true,
        );
        let program = usize::from(timer::BUILTIN).saturating_add(whens.len());
        if let Some(p) = present
            && let Some((fields, outs)) = self.fields.split_at_mut_checked(field::COUNT)
            && let Some(timers) = self.starts.get_mut(program..)
        {
            let state = State {
                fields,
                timers: &self.ms,
            };
            p.run(&mut Io {
                state: &state,
                clock: Clock {
                    state_us: frame.state_us,
                    now: frame.now,
                },
                bank: &mut self.bank,
                outs,
                timers,
            });
        }
        Ok(())
    }

    fn score_now(&mut self, t: &Tally, judged: u64) -> Scores {
        if !self.judged && *t != Tally::default() {
            self.judged = true;
        }
        scores(t, self.reducer.targets(), judged)
    }

    fn fill_fields(&mut self, frame: &SkinFrame<'_>, judged: u64, readouts: &Readouts) {
        let r = readouts;
        let t = frame.tally;
        let score = self.score_now(t, judged);
        let inputs = ScoreInputs {
            ex: t.ex_score,
            judged,
            targets: u64::from(self.reducer.targets()),
            updated: self.judged,
            best: self.score.best,
            pace: self.pace.as_deref(),
            target: self.score.target,
            random: self.random,
        };
        self.ratios = score_ratios(inputs);
        let gauge = frame
            .gauges
            .get(frame.gauge)
            .map_or(0, |g| gauge_permille(g.value));
        let sp = &r.speed;
        let kind = frame
            .gauges
            .get(frame.gauge)
            .and(self.gauge_desc(frame.gauge))
            .map(|d| d.look);
        let n = &r.native;
        let [native_ms, native_green, native_valid] = duration_fields(n.duration);
        let native: [i32; (field::NATIVE_FLOATING + 1 - field::NATIVE_HISPEED_X100) as usize] = [
            n.hispeed_x100.map_or(0, field_of),
            i32::from(n.hispeed_x100.is_some()),
            native_ms,
            native_green,
            native_valid,
            n.target_green.map_or(0, field_of),
            i32::from(n.target_green.is_some()),
            i32::from(n.sudden_white),
            i32::from(n.lift_white),
            i32::from(n.hidden_white),
            i32::from(n.floating),
        ];
        let head: [i32; field::DURATION_VARIANTS as usize] = [
            count(t.combo),
            count(t.max_combo),
            score.ex_score,
            count(t.bp),
            count(t.counts.perfect),
            count(t.counts.great),
            count(t.counts.good),
            count(t.counts.bad),
            count(t.counts.poor),
            count(t.empty_poor),
            count(self.reducer.targets()),
            gauge,
            100,
            score.rate_current_bp,
            score.rate_whole_bp,
            kind.unwrap_or(GaugeLook::Normal).schema_value(),
            i32::from(kind.is_some()),
            sp.bpm_current,
            sp.bpm_min,
            sp.bpm_max,
            sp.bpm_current_valid,
            sp.bpm_range_valid,
            r.remaining_s,
            r.elapsed_s,
            r.covers.cover,
            r.covers.lift,
            r.covers.hidden,
            r.covers.absolute,
            r.covers.cover_enabled,
            r.covers.lift_enabled,
            r.covers.hidden_enabled,
            r.covers.adjusting,
            sp.hispeed,
            sp.hispeed_valid,
            sp.duration_ms,
            sp.green,
            sp.duration_valid,
            count(t.fast()),
            count(t.slow()),
            count(t.early.perfect),
            count(t.late.perfect),
            count(t.early.great),
            count(t.late.great),
            count(t.early.good),
            count(t.late.good),
            count(t.early.bad),
            count(t.late.bad),
            count(t.early.poor),
            count(t.late.poor),
            count(t.empty_poor_early),
            count(t.empty_poor_late),
        ];
        let fields = head
            .into_iter()
            .chain(sp.variants.into_iter().flatten())
            .chain(native)
            .chain([r.bpm_change, r.bpm_change_valid, r.level, r.level_valid])
            .chain([
                i32::from(self.autoplay),
                self.reducer.recent.ms,
                i32::from(self.reducer.recent.imperfect),
            ])
            .chain(
                Lane::all()
                    .zip(self.reducer.lanes)
                    .map(|(lane, j)| j.read(frame.input.lane(lane))),
            )
            .chain([r.progress_ppm])
            .chain(self.chart_fields)
            .chain([score.point])
            .chain([
                i32::from(self.drawable_chart().present(ChartImage::Stage)),
                i32::from(self.drawable_chart().present(ChartImage::Back)),
            ])
            .chain(score_figures(inputs))
            .chain(r.settings)
            .chain(r.app)
            .chain(self.main_bpm)
            .chain([
                self.length_ms,
                self.chart_notes,
                self.lane_option,
                i32::from(self.replay),
            ]);
        for (slot, v) in self.fields.iter_mut().zip(fields) {
            *slot = v;
        }
    }

    fn fill_builtin(&mut self, frame: &SkinFrame<'_>) {
        let now = frame.now;
        let ready = (now >= self.ready_at).then_some(self.ready_at);
        let play = (now >= self.play_at).then_some(self.play_at);
        let shown = frame.gauges.get(frame.gauge);
        let failed = frame.closing;
        let gauge_max = match (
            play,
            self.reducer.gauge_max.get(frame.gauge).copied().flatten(),
            shown,
            self.reducer.gauge_top.get(frame.gauge),
        ) {
            (Some(_), Some(at), Some(g), Some(&top)) if g.value >= top => Some(at),
            _ => None,
        };
        let mut last_note = self.timer(timer::LAST_NOTE);
        if last_note.is_none() && frame.playing && now >= self.last_note_end {
            last_note = Some(self.last_note_end);
        }
        let beat = ready.and_then(|_| self.beat_start(now, frame.display_offset));
        let rhythm = self.rhythm_start(frame);
        let judge = self.reducer.judge;
        let mut set = |slot: u16, start: Option<TimeUs>| {
            if let Some(s) = self.starts.get_mut(usize::from(slot)) {
                *s = start;
            }
        };
        set(timer::READY, ready);
        set(
            timer::SCREEN,
            Some(TimeUs(now.0.saturating_sub(frame.screen_us))),
        );
        set(timer::PLAY, play);
        set(timer::FAILED, failed);
        set(timer::LAST_NOTE, last_note);
        set(timer::FULL_COMBO, self.reducer.full_combo);
        set(timer::GAUGE_MAX, gauge_max);
        set(timer::BEAT, beat);
        set(timer::RHYTHM, rhythm);
        set(timer::FADEOUT, frame.fading);
        set(timer::JUDGE, judge.map(|(_, at)| at));
        for grade in Grade::ALL {
            let at = judge.filter(|&(g, _)| g == grade).map(|(_, at)| at);
            set(grade.timer(), at);
        }
        set(timer::COMBO_UP, self.reducer.combo_up);
        set(timer::LOADING, None);
        for lane in Lane::all() {
            let l = lane.index();
            let hcn = self.hcn.get(l).copied().flatten();
            let gaining = hcn.filter(|h| h.gaining).map(|h| h.since);
            let damage = hcn.filter(|h| !h.gaining).map(|h| h.since);
            let hold = self
                .holds
                .get(l)
                .copied()
                .flatten()
                .map(|h| h.start)
                .or(gaining);
            let bomb = self.reducer.bomb.get(l).copied().flatten();
            let mine = self.reducer.mine.get(l).copied().flatten();
            let key = frame.input.lane(lane);
            let (press, release) = if key.held {
                (Some(key.pressed.unwrap_or(self.ready_at)), None)
            } else {
                (None, key.released)
            };
            set(lane_timer(LaneTimer::Press, lane), press);
            set(lane_timer(LaneTimer::Release, lane), release);
            set(lane_timer(LaneTimer::Bomb, lane), bomb);
            set(lane_timer(LaneTimer::Hold, lane), hold);
            set(lane_timer(LaneTimer::Mine, lane), mine);
            set(lane_timer(LaneTimer::HcnActive, lane), gaining);
            set(lane_timer(LaneTimer::HcnDamage, lane), damage);
        }
    }

    fn rhythm_start(&mut self, frame: &SkinFrame<'_>) -> Option<TimeUs> {
        let now = frame.now;
        if now < self.play_at {
            return None;
        }
        let section = self.graphs.section.is_some();
        let tail = frame.complete && (section || now < self.readout_end);
        if frame.closing.is_some() || !(frame.playing || tail) {
            return self.timer(timer::RHYTHM);
        }
        let value = self.rhythm.value(self.playhead.timeline(), now)?;
        now.checked_sub(TimeUs(value))
    }

    fn beat_start(&mut self, now: TimeUs, offset: TimeUs) -> Option<TimeUs> {
        let disp = now.0.saturating_add(offset.0).clamp(-DOMAIN, DOMAIN);
        let b = self.display.0.div_euclid(BEAT);
        let crossed = match self.beat {
            Some((cached, at)) if cached == b => at,
            _ => {
                let at = self.crossing(b, disp);
                self.beat = Some((b, at));
                at
            }
        };
        TimeUs(crossed).checked_sub(offset)
    }

    fn crossing(&self, b: i128, disp: i64) -> i64 {
        let target = b.saturating_mul(BEAT);
        let (mut lo, mut hi) = (-DOMAIN, disp);
        while lo < hi {
            let mid = (lo + hi).div_euclid(2);
            if self.playhead.position_at(TimeUs(mid)).0 >= target {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        hi
    }
}

#[cfg(test)]
mod tests {
    use super::green_half_up;

    fn reference(n: u128, d: u128) -> u128 {
        (6 * n + 5 * d) / (10 * d)
    }

    #[test]
    fn greens_round_half_up_at_full_width() {
        let max = u128::MAX;
        assert_eq!(
            green_half_up(max - 5, 12),
            Some(17_014_118_346_046_923_173_168_730_371_588_410_573)
        );
        assert_eq!(
            green_half_up(max - 6, 12),
            Some(17_014_118_346_046_923_173_168_730_371_588_410_572)
        );
        assert_eq!(
            green_half_up(max, 12),
            Some(17_014_118_346_046_923_173_168_730_371_588_410_573)
        );
        assert_eq!(green_half_up(max, 6), None);
        assert_eq!(green_half_up(max, max), Some(1));
        let t = max / 6;
        assert_eq!(green_half_up(5 * t, 6 * t), Some(1));
        assert_eq!(green_half_up(5 * t - 1, 6 * t), Some(0));
        let u = max / 12;
        assert_eq!(
            green_half_up(u, 1),
            Some(17_014_118_346_046_923_173_168_730_371_588_410_573)
        );
        assert_eq!(
            green_half_up(u - 1, 1),
            Some(17_014_118_346_046_923_173_168_730_371_588_410_572)
        );
        assert_eq!(green_half_up(t, 1), None);
        assert_eq!(green_half_up(max, 1), None);
        assert_eq!(green_half_up(1, 0), None);
        for d in 1..=60 {
            for n in 0..=600 {
                assert_eq!(green_half_up(n, d), Some(reference(n, d)), "{n}/{d}");
            }
        }
    }
}
