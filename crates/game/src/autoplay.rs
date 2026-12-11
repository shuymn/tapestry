use ::audio::{Channel, ScheduledSound};
use bms_model::{BgmEvent, Chart, LANE_COUNT, Note, NoteKind, SoundId, TimeUs};
use eval::{ControlId, PhysicalInputEvent};
use input::TimeOverflow;

use crate::logic::LogicError;

#[derive(Debug)]
pub struct Autoplay {
    pub events: Vec<PhysicalInputEvent>,
    pub schedule: Vec<ScheduledSound>,
    pub recorded: Vec<ControlId>,
}

impl Autoplay {
    #[must_use]
    pub const fn queue_capacity(&self) -> usize {
        self.events.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AutoplayError {
    #[error("autoplay cannot play this chart")]
    Plan(#[from] LogicError),
    #[error("autoplay cannot play this chart")]
    Time(#[from] TimeOverflow),
}

fn lane_sounds<'c>(
    notes: &'c [Note],
    keep: &'c impl Fn(&Note) -> bool,
) -> impl Iterator<Item = (TimeUs, SoundId)> + 'c {
    notes
        .iter()
        .filter(|n| !matches!(n.kind, NoteKind::Mine { .. }) && keep(n))
        .filter_map(|n| n.sound.map(|s| (n.time, s)))
}

#[must_use]
pub fn schedule_len(chart: &Chart) -> usize {
    schedule_len_where(chart, |_| true)
}

pub(crate) fn schedule_len_where(chart: &Chart, keep: impl Fn(&Note) -> bool) -> usize {
    chart
        .lanes
        .iter()
        .map(|notes| lane_sounds(notes, &keep).count())
        .fold(chart.bgm.len(), usize::saturating_add)
}

#[must_use]
pub fn schedule(chart: &Chart) -> Vec<ScheduledSound> {
    schedule_where(chart, |_| true, Channel::Key)
}

pub(crate) fn schedule_where(
    chart: &Chart,
    keep: impl Fn(&Note) -> bool,
    keys: Channel,
) -> Vec<ScheduledSound> {
    let mut out = Vec::with_capacity(schedule_len_where(chart, &keep));
    out.extend(merged(chart, &keep).map(|(event, key)| {
        let channel = if key { keys } else { Channel::Background };
        ScheduledSound::on(event, channel)
    }));
    out
}

static EVERY_NOTE: fn(&Note) -> bool = |_| true;

pub fn schedule_iter(chart: &Chart) -> impl Iterator<Item = BgmEvent> + '_ {
    merged(chart, &EVERY_NOTE).map(|(event, _)| event)
}

fn merged<'c>(
    chart: &'c Chart,
    keep: &'c impl Fn(&Note) -> bool,
) -> impl Iterator<Item = (BgmEvent, bool)> + 'c {
    let mut lanes = chart.lanes.each_ref().map(|notes| lane_sounds(notes, keep));
    let mut heads: [Option<(TimeUs, SoundId)>; LANE_COUNT] = [None; LANE_COUNT];
    for (head, lane) in heads.iter_mut().zip(&mut lanes) {
        *head = lane.next();
    }
    let mut bgm = chart.bgm.iter().peekable();
    std::iter::from_fn(move || {
        let mut earliest: Option<(usize, TimeUs)> = None;
        for (i, head) in heads.iter().enumerate() {
            if let Some((at, _)) = *head
                && earliest.is_none_or(|(_, e)| at < e)
            {
                earliest = Some((i, at));
            }
        }
        let next_bgm = bgm.peek().map(|b| b.time);
        match (earliest, next_bgm) {
            (None, None) => None,
            (Some((_, key)), Some(b)) if b <= key => bgm.next().map(|&e| (e, false)),
            (None, Some(_)) => bgm.next().map(|&e| (e, false)),
            (Some((i, _)), _) => {
                let (head, lane) = (heads.get_mut(i)?, lanes.get_mut(i)?);
                let (time, sound) = head.take()?;
                *head = lane.next();
                Some((BgmEvent { time, sound }, true))
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use ::audio::{Channel, ScheduledSound};
    use bms_model::{
        BgmEvent, Chart, ChartBuilder, LANE_COUNT, Lane, Note, NoteKind, SoundId, TimeUs,
    };

    use super::{schedule, schedule_iter, schedule_where};

    fn chart(seed: u64) -> Chart {
        let mut x = seed;
        let mut next = |n: u64| {
            x = x
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (x >> 33) % n
        };
        let mut b = ChartBuilder::new(150_000);
        for k in 0..40 {
            b = b.sound(&format!("{k}.wav"));
        }
        for _ in 0..30 {
            b = b.bgm(TimeUs(next(20) as i64 * 50_000), SoundId(next(40) as u16));
        }
        for lane in 0..LANE_COUNT as u8 {
            let lane = Lane::new(lane).unwrap();
            let mut t = 0;
            for _ in 0..12 {
                t += next(3) as i64 * 50_000 + 50_000;
                b = match next(5) {
                    0 => b.mine(lane, TimeUs(t), 10),
                    1 => {
                        let end = t + 25_000;
                        let b = b.long(lane, TimeUs(t), TimeUs(end));
                        t = end;
                        b
                    }
                    _ => b.tap(lane, TimeUs(t)),
                };
            }
        }
        let mut chart = b.build().unwrap();
        let mut n = 0_u16;
        for note in chart.lanes.iter_mut().flatten() {
            n += 1;
            note.sound = (!n.is_multiple_of(5)).then_some(SoundId(n % 40));
        }
        chart
    }

    fn expected(chart: &Chart, keep: impl Fn(&Note) -> bool, keys: Channel) -> Vec<ScheduledSound> {
        let mut all: Vec<(TimeUs, usize, ScheduledSound)> = chart
            .bgm
            .iter()
            .map(|&e| (e.time, 0, ScheduledSound::on(e, Channel::Background)))
            .collect();
        for (lane, notes) in chart.lanes.iter().enumerate() {
            for n in notes {
                if matches!(n.kind, NoteKind::Mine { .. }) || !keep(n) {
                    continue;
                }
                if let Some(sound) = n.sound {
                    all.push((
                        n.time,
                        1 + lane,
                        ScheduledSound {
                            time: n.time,
                            sound,
                            channel: keys,
                        },
                    ));
                }
            }
        }
        all.sort_by_key(|&(t, source, _)| (t, source));
        all.into_iter().map(|(_, _, e)| e).collect()
    }

    #[test]
    fn schedule_iter_matches_schedule() {
        let untagged = |s: &[ScheduledSound]| {
            s.iter()
                .map(|e| BgmEvent {
                    time: e.time,
                    sound: e.sound,
                })
                .collect::<Vec<_>>()
        };
        for seed in 0..32 {
            let chart = chart(seed);
            let all = expected(&chart, |_| true, Channel::Key);
            assert!(all.len() > 60, "{seed}: {}", all.len());
            assert!(all.iter().any(|e| e.channel == Channel::Key), "{seed}");
            assert!(
                all.iter().any(|e| e.channel == Channel::Background),
                "{seed}"
            );
            assert_eq!(
                schedule_iter(&chart).collect::<Vec<_>>(),
                untagged(&all),
                "{seed}"
            );
            assert_eq!(schedule(&chart), all, "{seed}");
            let outside = |n: &Note| n.time < TimeUs(300_000) || n.time >= TimeUs(700_000);
            let practice = expected(&chart, outside, Channel::Background);
            assert!(practice.iter().all(|e| e.channel == Channel::Background));
            assert_eq!(
                schedule_where(&chart, outside, Channel::Background),
                practice,
                "{seed}"
            );
        }
    }
}
