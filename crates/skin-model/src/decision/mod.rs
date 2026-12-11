#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
#![deny(clippy::float_arithmetic, clippy::float_cmp)]

pub(crate) mod schema;

use bms_model::TimeUs;

use self::schema::timer;
use crate::expr::{State, TIMER_OFF};
use crate::result::Strings;
use crate::result::view::ResultLabels;
use crate::widget::Starts;
use crate::widget::glyphs::{BitmapLines, GlyphLine};
use crate::widget::text::{ChartText, TextTable};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecisionTimers {
    pub screen: Option<TimeUs>,
    pub fadeout: Option<TimeUs>,
    pub input: Option<TimeUs>,
}

impl DecisionTimers {
    #[must_use]
    pub const fn at(choice: TimeUs, timing: &DecisionTiming, now: TimeUs) -> Self {
        let fadeout = TimeUs(choice.0.saturating_add(timing.scene.0));
        let input = TimeUs(choice.0.saturating_add(timing.input.0));
        Self {
            screen: Some(choice),
            fadeout: if now.0 >= fadeout.0 {
                Some(fadeout)
            } else {
                None
            },
            input: if now.0 >= input.0 { Some(input) } else { None },
        }
    }
}

pub const MAX_DECISION_PHASE: TimeUs = TimeUs(10_000_000);

/// What a decision skin declares for its screen's timing, in µs: the
/// source's `scene`, `fadeout` and `input`
/// (`skin/json/JsonSkin.java:14-16`), each 0 when not declared. The
/// fade-out starts at `scene` from the choice and the screen ends at
/// `scene + fadeout`; `input` starts the input timer and changes nothing
/// else (design.md "Play Lifecycle", the decision screen).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecisionTiming {
    pub scene: TimeUs,
    pub fadeout: TimeUs,
    pub input: TimeUs,
}

#[derive(Clone, Copy, Debug)]
pub struct DecisionFrame<'a> {
    pub now: TimeUs,
    pub target: [u32; 2],
    pub layout: &'a crate::layout::Layout,
    pub timers: DecisionTimers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DecisionError {
    #[error("the skin or the state is not a decision skin's")]
    Kind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DecisionStrings(Strings);

impl DecisionStrings {
    #[must_use]
    pub fn new(labels: &ResultLabels) -> Self {
        let mut s = Strings::default();
        s.set(labels);
        Self(s)
    }

    pub(crate) fn chart(&self) -> ChartText<'_> {
        self.0.chart()
    }

    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        self.0.capacity()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DecisionLabels<'a> {
    pub text: &'a TextTable,
    pub bitmap: &'a BitmapLines,
}

#[derive(Clone, Debug)]
pub struct DecisionScreen {
    pub(crate) skin: u64,
    starts: Box<[Option<TimeUs>]>,
    ms: Box<[i32]>,
    pub(crate) strings: Strings,
    pub(crate) text: TextTable,
    pub(crate) bitmap: Box<[Option<GlyphLine>]>,
}

impl DecisionScreen {
    pub(crate) fn new(skin: u64, whens: usize, text_slots: usize) -> Self {
        let slots = usize::from(timer::BUILTIN).saturating_add(whens);
        Self {
            skin,
            starts: vec![None; slots].into_boxed_slice(),
            ms: vec![TIMER_OFF; slots].into_boxed_slice(),
            strings: Strings::default(),
            text: TextTable::new(vec![None; text_slots]),
            bitmap: vec![None; text_slots].into_boxed_slice(),
        }
    }

    pub(crate) fn inert(skin: u64) -> Self {
        Self::new(skin, 0, 0)
    }

    #[must_use]
    pub fn state(&self) -> State<'_> {
        State {
            fields: &[],
            timers: &self.ms,
        }
    }

    pub(crate) fn starts(&self) -> Starts<'_> {
        Starts(&self.starts)
    }

    pub(crate) fn slots(&self) -> usize {
        self.ms.len()
    }

    pub(crate) fn fill(
        &mut self,
        now: TimeUs,
        timers: &DecisionTimers,
        whens: &[crate::expr::Program],
    ) {
        for (start, at) in self
            .starts
            .iter_mut()
            .zip([timers.screen, timers.fadeout, timers.input])
        {
            *start = at;
        }
        crate::play::timers::read_screen_timers(
            usize::from(timer::BUILTIN),
            now,
            &[],
            &mut self.starts,
            &mut self.ms,
            whens,
            |_| true,
        );
    }
}
