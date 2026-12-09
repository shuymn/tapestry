#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::fmt;

use bms_model::{Chart, Lane, LnMode, SoundId, TimeUs};
use eval::{
    Conditions, DeviceProfile, EvalError, EvalInput, Evaluator, GaugeState, InputStart,
    JudgeAssist, JudgeEvent, PhysicalInputEvent, Published, SourceId, SourceState, Staged, merge,
    watermark,
};
use input::SourceReader;
use rules::RulePreset;

use bms_model::ChartProfile;

use crate::judge_bins::{JudgeBins, NoteBins};
use crate::policy::GaugeIndex;
use crate::render::{OffsetRing, PlayView, RenderSide, RenderSink, ViewWriter, render_link};

pub trait EventSink {
    fn receive(&mut self, ev: &JudgeEvent);
    fn key_sound(&mut self, lane: Lane, sound: SoundId, origin: TimeUs) {
        let _ = (lane, sound, origin);
    }
}

pub trait SourceRead {
    fn published(&self) -> Published;
    fn pop(&mut self) -> Option<PhysicalInputEvent>;
    fn is_empty(&self) -> bool;
}

impl SourceRead for SourceReader {
    fn published(&self) -> Published {
        Self::published(self)
    }

    fn pop(&mut self) -> Option<PhysicalInputEvent> {
        Self::pop(self)
    }

    fn is_empty(&self) -> bool {
        Self::is_empty(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogicConfig {
    pub inputs: usize,
    pub effects: usize,
    pub ln_mode: LnMode,
    pub judge: JudgeAssist,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LogicError {
    #[error("evaluation cannot start")]
    Eval(#[source] EvalError),
    #[error("{0} sources exceed the source id range")]
    TooManySources(usize),
    #[error("the play cannot start at the earliest time")]
    StartAtMinimum,
    #[error(
        "the play is too long to record with these controls: it needs room for {needed} inputs, and {allowed} fit{hint}",
        hint = if *section { "" } else { "; practice a section" }
    )]
    RecordingTooLarge {
        needed: usize,
        allowed: usize,
        section: bool,
    },
    #[error("the record's {recorded} sources did not open as recorded ({opened} opened)")]
    ReplaySources { recorded: usize, opened: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbortCause {
    FocusLoss,
    LastSourceRemoved,
    Overflow,
    Retry,
    Quit,
    Suspend,
    OutputFailed,
    GaugeFailed,
    ScreenFailed,
    InputFailed,
    RestoreFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Advance {
    pub watermark: Option<TimeUs>,
    pub emitted: usize,
    pub complete: bool,
    pub aborted: Option<AbortCause>,
    pub finalization_delay: Option<TimeUs>,
    pub judgment_latency: Option<TimeUs>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub events: Vec<PhysicalInputEvent>,
    pub device: DeviceProfile,
    pub start: InputStart,
    pub finalized: Option<TimeUs>,
    pub ln_mode: LnMode,
}

impl Record {
    #[must_use]
    pub fn eval_input(&self) -> Option<EvalInput> {
        self.finalized.map(|finalized| EvalInput {
            events: self.events.clone(),
            device: self.device.clone(),
            start: self.start.clone(),
            finalized: Some(finalized),
            section: None,
            ln_mode: self.ln_mode,
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Source {
    last_popped: Option<TimeUs>,
    drained: bool,
}

pub struct Logic<'a, R = SourceReader> {
    evaluator: Evaluator<'a>,
    device: &'a DeviceProfile,
    start: InputStart,
    readers: Vec<R>,
    sources: Vec<Source>,
    staged: Vec<Staged>,
    inputs: usize,
    max_events: usize,
    emitted: u64,
    published: Vec<Published>,
    merged: Vec<PhysicalInputEvent>,
    out: Vec<JudgeEvent>,
    record: Vec<PhysicalInputEvent>,
    render: RenderSink,
    sinks: Vec<Box<dyn EventSink + Send + 'a>>,
    view: ViewWriter,
    offsets: OffsetRing,
    judge_bins: Box<JudgeBins>,
    note_bins: NoteBins,
    displayed: GaugeIndex,
    playing: bool,
    closing: Option<TimeUs>,
    fading: Option<TimeUs>,
    #[cfg(feature = "dev-tools")]
    stopped: bool,
    finalized: Option<TimeUs>,
    overflowed: bool,
    aborted: Option<AbortCause>,
    feedback_dropped: u64,
}

impl<R> fmt::Debug for Logic<'_, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Logic")
            .field("sources", &self.sources.len())
            .field("finalized", &self.finalized)
            .field("recorded", &self.record.len())
            .field("overflowed", &self.overflowed)
            .field("aborted", &self.aborted)
            .finish_non_exhaustive()
    }
}

impl<'a, R: SourceRead> Logic<'a, R> {
    pub fn new(
        chart: &'a Chart,
        rule: &'a RulePreset,
        device: &'a DeviceProfile,
        start: &InputStart,
        readers: Vec<R>,
        config: LogicConfig,
        sinks: Vec<Box<dyn EventSink + Send + 'a>>,
    ) -> Result<(Self, RenderSide), LogicError> {
        Self::with_section(chart, rule, device, start, None, readers, config, sinks)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the play's parts, as `new` takes them, and its section"
    )]
    pub fn with_section(
        chart: &'a Chart,
        rule: &'a RulePreset,
        device: &'a DeviceProfile,
        start: &InputStart,
        section: Option<&eval::Section>,
        readers: Vec<R>,
        config: LogicConfig,
        sinks: Vec<Box<dyn EventSink + Send + 'a>>,
    ) -> Result<(Self, RenderSide), LogicError> {
        let n = readers.len();
        if n > usize::from(u16::MAX) + 1 {
            return Err(LogicError::TooManySources(n));
        }
        let budget = config.inputs.saturating_add(n);
        let conditions = Conditions {
            ln_mode: config.ln_mode,
            judge: config.judge,
        };
        let evaluator = Evaluator::new(chart, rule, conditions, device, start, section, budget)
            .map_err(LogicError::Eval)?;
        let per_source = config.inputs.saturating_add(1);
        let staged = (0..n)
            .map(|i| {
                let id = SourceId(u16::try_from(i).unwrap_or(u16::MAX));
                Staged::with_capacity(id, per_source)
            })
            .collect();
        let sources = vec![Source::default(); n];
        let initial = PlayView {
            finalized: None,
            tally: *evaluator.tally(),
            gauges: evaluator.gauges().to_vec(),
            notes: evaluator.notes().clone(),
            input: *evaluator.input(),
            complete: false,
            playing: false,
            closing: None,
            fading: None,
            #[cfg(feature = "dev-tools")]
            stopped: false,
            events: 0,
            offsets: OffsetRing::EMPTY,
            judge_bins: JudgeBins::boxed(),
            displayed: GaugeIndex(0),
        };
        let (render, view, side) = render_link(config.effects, &initial);
        let max_events = evaluator.max_events(budget);
        let logic = Self {
            evaluator,
            device,
            start: start.clone(),
            readers,
            sources,
            staged,
            inputs: budget,
            max_events,
            emitted: 0,
            published: vec![Published::open(TimeUs(i64::MIN)); n],
            merged: Vec::with_capacity(budget),
            out: Vec::with_capacity(max_events),
            record: Vec::with_capacity(budget),
            render,
            sinks,
            view,
            offsets: OffsetRing::EMPTY,
            judge_bins: JudgeBins::boxed(),
            note_bins: NoteBins::default(),
            displayed: GaugeIndex(0),
            playing: false,
            closing: None,
            fading: None,
            #[cfg(feature = "dev-tools")]
            stopped: false,
            finalized: None,
            overflowed: false,
            aborted: None,
            feedback_dropped: 0,
        };
        Ok((logic, side))
    }

    pub fn advance_to(&mut self, now: TimeUs) -> Advance {
        self.advance_showing(now, |_, _| None)
    }

    pub fn advance_showing(
        &mut self,
        now: TimeUs,
        show: impl FnOnce(&[GaugeState], usize) -> Option<GaugeIndex>,
    ) -> Advance {
        self.out.clear();
        let w = if self.aborted.is_some() {
            None
        } else {
            self.take_inputs()
        };
        match w {
            Some(w) => self.advance_through(now, w, show),
            None => {
                if self.show(show) {
                    self.publish_view();
                }
                self.idle()
            }
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    fn show(&mut self, show: impl FnOnce(&[GaugeState], usize) -> Option<GaugeIndex>) -> bool {
        match show(self.evaluator.gauges(), self.out.len()) {
            Some(displayed) if displayed != self.displayed => {
                self.displayed = displayed;
                true
            }
            _ => false,
        }
    }

    pub fn hold(&mut self) -> Advance {
        self.out.clear();
        if self.aborted.is_none() {
            let _ = self.take_inputs();
        }
        self.idle()
    }

    fn take_inputs(&mut self) -> Option<TimeUs> {
        let open = self.read_publications();
        let Some(w) = watermark(&self.published, self.device).filter(|_| open) else {
            self.abort(AbortCause::LastSourceRemoved);
            return None;
        };
        for (((s, r), p), staged) in self
            .sources
            .iter_mut()
            .zip(&mut self.readers)
            .zip(&self.published)
            .zip(&mut self.staged)
        {
            let up_to = p.received_up_to;
            if p.state == SourceState::Retired {
                continue;
            }
            s.drained = false;
            while s.last_popped.is_none_or(|t| t <= up_to) {
                let Some(ev) = r.pop() else {
                    s.drained = true;
                    break;
                };
                s.last_popped = Some(ev.received);
                if self.record.len() >= self.inputs {
                    self.overflowed = true;
                    break;
                }
                self.record.push(ev);
                if staged.push(ev).is_err() {
                    self.overflowed = true;
                    break;
                }
            }
            if self.overflowed {
                break;
            }
        }
        if self.overflowed {
            self.abort(AbortCause::Overflow);
            return None;
        }
        Some(w)
    }

    fn advance_through(
        &mut self,
        now: TimeUs,
        w: TimeUs,
        show: impl FnOnce(&[GaugeState], usize) -> Option<GaugeIndex>,
    ) -> Advance {
        merge(&mut self.staged, self.device, w, &mut self.merged);
        let refused = self
            .merged
            .iter()
            .any(|&ev| self.evaluator.push_input(ev).is_err());
        self.merged.clear();
        if refused {
            self.abort(AbortCause::Overflow);
            if self.show(show) {
                self.publish_view();
            }
            return self.idle();
        }
        if self.evaluator.advance_to(w, &mut self.out).is_ok() {
            self.finalized = Some(w);
        }
        self.emitted += self.out.len() as u64;
        let mut oldest: Option<TimeUs> = None;
        let mut counted = false;
        for ev in &self.out {
            self.offsets.record(ev);
            counted |= self.note_bins.count(ev, &mut self.judge_bins);
            self.render.receive(ev);
            for sink in &mut self.sinks {
                sink.receive(ev);
            }
            if let Some(o) = ev.origin {
                oldest = Some(oldest.map_or(o, |t| t.min(o)));
            }
        }
        if counted {
            self.judge_bins.revision += 1;
        }
        self.retire_drained();
        self.show(show);
        self.publish_view();
        Advance {
            watermark: Some(w),
            emitted: self.out.len(),
            complete: self.evaluator.is_complete(),
            aborted: None,
            finalization_delay: Some(TimeUs(now.0.saturating_sub(w.0))),
            judgment_latency: oldest.map(|o| TimeUs(now.0.saturating_sub(o.0))),
        }
    }

    pub fn feedback_to(&mut self) -> Option<TimeUs> {
        self.out.clear();
        let open = self.read_publications();
        let w = watermark(&self.published, self.device).filter(|_| open)?;
        let room = self.merged.capacity();
        let mut staged: usize = self.staged.iter().map(Staged::len).sum();
        for (((s, r), p), buffer) in self
            .sources
            .iter_mut()
            .zip(&mut self.readers)
            .zip(&self.published)
            .zip(&mut self.staged)
        {
            let up_to = p.received_up_to;
            if p.state == SourceState::Retired {
                continue;
            }
            s.drained = false;
            while s.last_popped.is_none_or(|t| t <= up_to) {
                let Some(ev) = r.pop() else {
                    s.drained = true;
                    break;
                };
                s.last_popped = Some(ev.received);
                if staged >= room || buffer.push(ev).is_err() {
                    self.feedback_dropped = self.feedback_dropped.saturating_add(1);
                } else {
                    staged += 1;
                }
            }
        }
        merge(&mut self.staged, self.device, w, &mut self.merged);
        let sinks = &mut self.sinks;
        self.evaluator
            .feedback_to(&self.merged, w, |lane, sound, origin| {
                for sink in sinks.iter_mut() {
                    sink.key_sound(lane, sound, origin);
                }
            });
        self.merged.clear();
        self.retire_drained();
        self.publish_view();
        Some(w)
    }

    fn read_publications(&mut self) -> bool {
        let mut open = false;
        for (r, p) in self.readers.iter().zip(&mut self.published) {
            if p.state != SourceState::Retired {
                *p = r.published();
            }
            open |= p.state == SourceState::Open;
        }
        open
    }

    fn retire_drained(&mut self) {
        for ((s, p), staged) in self
            .sources
            .iter()
            .zip(&mut self.published)
            .zip(&self.staged)
        {
            p.retire_if_drained(s.drained, staged);
        }
    }

    #[must_use]
    pub const fn feedback_dropped(&self) -> u64 {
        self.feedback_dropped
    }

    pub fn abort(&mut self, cause: AbortCause) {
        if self.aborted.is_some() {
            return;
        }
        self.aborted = Some(cause);
        self.overflowed |= cause == AbortCause::Overflow;
        self.drain_queues();
    }

    pub fn drain_after_close(&mut self) {
        if self.aborted.is_some() {
            self.drain_queues();
        }
    }

    fn drain_queues(&mut self) {
        for (r, p) in self.readers.iter_mut().zip(&self.published) {
            if p.state == SourceState::Retired {
                continue;
            }
            while let Some(ev) = r.pop() {
                if self.record.len() < self.inputs {
                    self.record.push(ev);
                } else {
                    self.overflowed = true;
                }
            }
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub const fn set_playing(&mut self, playing: bool) {
        self.playing = playing;
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn stop_playing(&mut self) {
        self.playing = false;
        #[cfg(feature = "dev-tools")]
        {
            self.stopped = true;
        }
        self.publish_view();
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn enter_closing(&mut self, at: TimeUs) {
        self.playing = false;
        self.closing = Some(at);
        #[cfg(feature = "dev-tools")]
        {
            self.stopped = true;
        }
        self.publish_view();
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn set_displayed(&mut self, displayed: GaugeIndex) {
        if self.displayed != displayed {
            self.displayed = displayed;
            self.publish_view();
        }
    }

    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn enter_fade(&mut self, at: TimeUs) {
        self.fading = Some(at);
        self.publish_view();
    }

    #[must_use]
    pub fn events(&self) -> &[JudgeEvent] {
        &self.out
    }

    #[must_use]
    pub const fn max_events(&self) -> usize {
        self.max_events
    }

    pub fn add_sink(&mut self, sink: Box<dyn EventSink + Send + 'a>) {
        self.sinks.push(sink);
    }

    #[must_use]
    pub const fn finalized(&self) -> Option<TimeUs> {
        self.finalized
    }

    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.evaluator.is_complete()
    }

    #[must_use]
    pub const fn aborted(&self) -> Option<AbortCause> {
        self.aborted
    }

    #[must_use]
    pub const fn overflowed(&self) -> bool {
        self.overflowed
    }

    #[must_use]
    pub fn gauges(&self) -> &[GaugeState] {
        self.evaluator.gauges()
    }

    #[must_use]
    pub fn view(&self) -> PlayView {
        PlayView {
            finalized: self.finalized,
            tally: *self.evaluator.tally(),
            gauges: self.evaluator.gauges().to_vec(),
            notes: self.evaluator.notes().clone(),
            input: *self.evaluator.input(),
            complete: self.evaluator.is_complete(),
            playing: self.playing,
            closing: self.closing,
            fading: self.fading,
            #[cfg(feature = "dev-tools")]
            stopped: self.stopped,
            events: self.emitted,
            offsets: self.offsets,
            judge_bins: self.judge_bins.clone(),
            displayed: self.displayed,
        }
    }

    pub fn bin_judgments(&mut self, chart: &Chart, profile: &ChartProfile) -> bool {
        let bins = NoteBins::of(chart, profile);
        let available = bins.is_some();
        self.note_bins = bins.unwrap_or_default();
        self.judge_bins.available = available;
        self.judge_bins.revision += 1;
        self.publish_view();
        available
    }

    #[must_use]
    pub fn into_record(self) -> Record {
        Record {
            ln_mode: self.evaluator.ln_mode(),
            events: self.record,
            device: self.device.clone(),
            start: self.start,
            finalized: self.finalized,
        }
    }

    #[must_use]
    pub const fn start(&self) -> &InputStart {
        &self.start
    }

    #[must_use]
    pub fn record(&self) -> Record {
        Record {
            events: self.record.clone(),
            device: self.device.clone(),
            start: self.start.clone(),
            finalized: self.finalized,
            ln_mode: self.evaluator.ln_mode(),
        }
    }

    fn idle(&self) -> Advance {
        Advance {
            watermark: None,
            emitted: 0,
            complete: self.evaluator.is_complete(),
            aborted: self.aborted,
            finalization_delay: None,
            judgment_latency: None,
        }
    }

    fn publish_view(&mut self) {
        let v = self.view.input_buffer_mut();
        v.finalized = self.finalized;
        v.tally = *self.evaluator.tally();
        v.gauges.clear();
        v.gauges.extend_from_slice(self.evaluator.gauges());
        let notes = self.evaluator.notes();
        if v.notes.revision() != notes.revision() {
            v.notes.copy_from(notes);
        }
        v.input = *self.evaluator.input();
        v.complete = self.evaluator.is_complete();
        v.playing = self.playing;
        v.closing = self.closing;
        v.fading = self.fading;
        #[cfg(feature = "dev-tools")]
        {
            v.stopped = self.stopped;
        }
        v.events = self.emitted;
        v.offsets = self.offsets;
        v.displayed = self.displayed;
        if v.judge_bins.revision != self.judge_bins.revision {
            v.judge_bins.copy_from(&self.judge_bins);
        }
        self.view.publish();
    }
}
