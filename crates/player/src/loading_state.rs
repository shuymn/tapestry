//! The loading lifetime's state on the producers' side (design.md
//! "Rendering and Skins", loading state): what a loading frame shows of
//! the load accumulates here, before the slot the render thread takes it
//! from. Typed inputs ([`LoadInput`]) update one state per lifetime
//! ([`LifetimeState`]), and each update publishes the whole state with its
//! sequence number ([`LoadingUpdate`]), so a newer publication always
//! carries everything an older one did: the bank's completion and the
//! readiness are state, never notices a later update could overwrite.
//! Everything here runs before recording opens, where allocation is
//! allowed.

#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use std::sync::Arc;

use bms_model::TimeUs;
use game::adjustment::PresentationSnapshot;
use rules::RulePreset;
use skin_model::{GaugeDesc, LoadingGauge};

use crate::loading_text::{ChosenChart, ChosenScore, LoadingText, Stage};

/// One typed input to a loading lifetime's state.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "a lifetime's chart comes once; boxing it would only add an allocation"
)]
pub enum LoadInput {
    /// What the load is doing; the sounds' stage carries their count when
    /// it is known ([`Stage::known_sounds`]).
    Stage(Stage),
    /// The sound bank is complete, an empty one included.
    BankComplete,
    /// The attempt is ready: its preparation, a round's restore check and
    /// the last look for a quit or a failure passed, before the commit and
    /// the end of loading.
    Ready,
    /// The shown gauge's descriptor, replacing the one before whole;
    /// `None` when the preset has no such gauge.
    Gauge(Option<LoadingGauge>),
    /// The chosen chart's fields, replacing those before; a change takes
    /// the next text revision.
    Chart(ChosenChart),
    Read {
        chart_sha256: [u8; 32],
        preset_sha256: [u8; 32],
    },
    Score(Option<skin_model::LoadingScore>),
}

/// The whole state of a loading lifetime as one publication carries it
/// (design.md "Play Lifecycle", who loads): bound to the lifetime it was
/// published in, and ordered by its sequence number. Nothing reads these
/// back out of the formatted lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadingUpdate {
    /// The publication's number in its lifetime, from 1: a later
    /// publication has a larger one.
    pub seq: u64,
    /// The lifetime's origin on the loading clock.
    pub origin: TimeUs,
    /// What the load is doing.
    pub stage: Stage,
    /// The progress, 0 to 100 ([`LifetimeState::percent`]).
    pub percent: u8,
    /// The shown gauge's descriptor; `None` leaves what depends on it
    /// undrawn.
    pub gauge: Option<LoadingGauge>,
    /// The chosen chart's fields, each `None` while unavailable.
    pub chart: Arc<ChosenChart>,
    /// The settings a skin's loading frame reads (the stored covers and
    /// their switches, the adjustment mode, the display offset and the
    /// hi-speed fix), as the adjustments held them when the lifetime
    /// began; `None` without adjustments.
    pub settings: Option<PresentationSnapshot>,
    /// The revision of `chart`, from 1: it changes whenever the fields
    /// do.
    pub revision: u64,
    /// The play preset's name.
    pub preset: String,
    /// Whether it is a practice's Start.
    pub practice: bool,
    /// Whether the play loaded is autoplay.
    pub autoplay: bool,
    /// The lane option the chart is loaded with
    /// ([`LoadingText::lane_option`]).
    pub lane_option: u8,
    pub score: Option<skin_model::LoadingScore>,
}

/// One loading lifetime's state, accumulated from its typed inputs.
#[derive(Clone, Debug)]
pub struct LifetimeState {
    lifetime: u64,
    seq: u64,
    origin: TimeUs,
    stage: Stage,
    /// The sounds done and the files to decode, as last reported with a
    /// known count.
    sounds: Option<(usize, usize)>,
    bank: bool,
    ready: bool,
    gauge: Option<LoadingGauge>,
    chart: Arc<ChosenChart>,
    candidate: Option<ChosenScore>,
    chosen: bool,
    score: Option<skin_model::LoadingScore>,
    settings: Option<PresentationSnapshot>,
    revision: u64,
    preset: String,
    practice: bool,
    autoplay: bool,
    lane_option: u8,
}

impl LifetimeState {
    /// The state of lifetime `lifetime` begun at `origin` on the loading
    /// clock, for the chart and preset `text` names, with the shown
    /// gauge's descriptor `gauge` and the adjustments' `settings`: reading
    /// the chart, progress 0, the chart's fields at revision 1, nothing
    /// published yet, so its first publication carries all of them.
    pub fn new(
        lifetime: u64,
        origin: TimeUs,
        text: &LoadingText,
        gauge: Option<LoadingGauge>,
        settings: Option<PresentationSnapshot>,
    ) -> Self {
        Self {
            lifetime,
            seq: 0,
            origin,
            stage: Stage::Chart,
            sounds: None,
            bank: false,
            ready: false,
            gauge,
            chart: Arc::new(text.chart.clone()),
            candidate: text.score,
            chosen: text.score.is_some(),
            score: None,
            settings,
            revision: 1,
            preset: text.preset.clone(),
            practice: text.practice,
            autoplay: text.autoplay,
            lane_option: text.lane_option,
        }
    }

    #[cfg(all(test, feature = "dev-tools"))]
    pub const fn score(&self) -> Option<skin_model::LoadingScore> {
        self.score
    }

    /// The lifetime it belongs to.
    pub const fn lifetime(&self) -> u64 {
        self.lifetime
    }

    /// The lifetime's origin on the loading clock: where it began, or
    /// where it was revealed when held.
    pub const fn origin(&self) -> TimeUs {
        self.origin
    }

    /// The stage last reported (tests).
    #[cfg(all(test, feature = "dev-tools"))]
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    /// The lifetime is shown from `origin` on the loading clock (a lifetime
    /// made at a choice and revealed at the decision screen's deadline):
    /// the whole state published again under the next sequence number,
    /// from the new origin.
    pub fn restart(&mut self, origin: TimeUs) -> LoadingUpdate {
        self.origin = origin;
        self.apply(LoadInput::Chart((*self.chart).clone()))
    }

    /// Applies `input` and publishes the whole state under the next
    /// sequence number.
    pub fn apply(&mut self, input: LoadInput) -> LoadingUpdate {
        match input {
            LoadInput::Stage(stage) => {
                self.stage = stage;
                if let Some(known) = stage.known_sounds() {
                    self.sounds = Some(known);
                }
            }
            LoadInput::BankComplete => self.bank = true,
            LoadInput::Ready => self.ready = true,
            LoadInput::Gauge(gauge) => self.gauge = gauge,
            LoadInput::Chart(chart) => {
                if *self.chart != chart {
                    self.chart = Arc::new(chart);
                    self.revision = self.revision.saturating_add(1);
                }
            }
            LoadInput::Read {
                chart_sha256,
                preset_sha256,
            } => {
                self.score = self
                    .candidate
                    .take()
                    .filter(|c| c.chart_sha256 == chart_sha256 && c.preset_sha256 == preset_sha256)
                    .map(|c| c.score);
            }
            LoadInput::Score(score) => {
                if self.chosen {
                    self.candidate = None;
                    self.score = score;
                }
            }
        }
        self.seq = self.seq.saturating_add(1);
        LoadingUpdate {
            seq: self.seq,
            origin: self.origin,
            stage: self.stage,
            percent: self.percent(),
            gauge: self.gauge,
            chart: Arc::clone(&self.chart),
            settings: self.settings,
            revision: self.revision,
            preset: self.preset.clone(),
            practice: self.practice,
            autoplay: self.autoplay,
            lane_option: self.lane_option,
            score: self.score,
        }
    }

    /// The progress in %, the one mapping of the state: 100 once ready,
    /// else 90 once the bank is complete, else `⌊90 · min(done, files) /
    /// files⌋` of the sounds' last known count, computed in 128-bit
    /// integers, else 0. A count not known yet and every other stage
    /// leave it where it is.
    pub fn percent(&self) -> u8 {
        if self.ready {
            return 100;
        }
        if self.bank {
            return 90;
        }
        let Some((done, files)) = self.sounds else {
            return 0;
        };
        let wide = |n: usize| u128::try_from(n).unwrap_or(u128::MAX);
        let files = wide(files).max(1);
        let done = wide(done).min(files);
        u8::try_from(90 * done / files).unwrap_or(90)
    }
}

/// The descriptor of gauge `index` of `preset`, the one the player shows:
/// its look, start, maximum, border and index; `None` when the
/// preset has no such gauge.
pub fn shown_gauge(preset: &RulePreset, index: usize) -> Option<LoadingGauge> {
    preset
        .gauges
        .get(index)
        .map(|rule| LoadingGauge::of(index, &GaugeDesc::from_rule(rule)))
}

#[cfg(test)]
mod tests {
    use bms_model::TimeUs;

    use super::{LifetimeState, LoadInput, shown_gauge};
    use crate::loading_text::{ChosenChart, LoadingText, Stage};

    fn state() -> LifetimeState {
        let text = LoadingText {
            title: "B".to_owned(),
            chart: ChosenChart {
                title: Some("B".to_owned()),
                ..ChosenChart::default()
            },
            ..LoadingText::default()
        };
        LifetimeState::new(3, TimeUs(1_000), &text, None, None)
    }

    /// The progress starts at 0; an unknown count of sounds and the
    /// loudness's wait before decoding claim no sound work done; a known
    /// count gives `⌊90 · done / files⌋`, 40 at 4 of 9; the other stages
    /// keep it; the bank's completion gives 90, an empty bank's too, and
    /// only readiness gives 100.
    #[test]
    fn progress_follows_the_load() {
        let mut s = state();
        assert_eq!(s.percent(), 0);
        let percent = |s: &mut LifetimeState, input| s.apply(input).percent;
        assert_eq!(percent(&mut s, LoadInput::Stage(Stage::Loudness)), 0);
        let unknown = Stage::Sounds { done: 0, files: 0 };
        assert_eq!(percent(&mut s, LoadInput::Stage(unknown)), 0);
        let four = Stage::Sounds { done: 4, files: 9 };
        assert_eq!(percent(&mut s, LoadInput::Stage(four)), 40);
        assert_eq!(percent(&mut s, LoadInput::Stage(unknown)), 40);
        assert_eq!(percent(&mut s, LoadInput::Stage(Stage::Loudness)), 40);
        let past = Stage::Sounds { done: 12, files: 9 };
        assert_eq!(percent(&mut s, LoadInput::Stage(past)), 90);
        let all = Stage::Sounds {
            done: usize::MAX,
            files: usize::MAX,
        };
        assert_eq!(percent(&mut s, LoadInput::Stage(all)), 90);
        assert_eq!(percent(&mut s, LoadInput::Stage(Stage::Screen)), 90);
        assert_eq!(percent(&mut s, LoadInput::Ready), 100);
        assert_eq!(percent(&mut s, LoadInput::Stage(Stage::Scan)), 100);

        let mut empty = state();
        assert_eq!(percent(&mut empty, LoadInput::Stage(unknown)), 0);
        assert_eq!(percent(&mut empty, LoadInput::BankComplete), 90);
        assert_eq!(percent(&mut empty, LoadInput::Stage(Stage::Loudness)), 90);
        assert_eq!(percent(&mut empty, LoadInput::Stage(Stage::Screen)), 90);
        assert_eq!(percent(&mut empty, LoadInput::Ready), 100);
    }

    /// A lifetime's first publication carries the settings it began with,
    /// and every later one keeps them, a restart's included.
    #[test]
    fn the_first_publication_carries_the_settings() {
        let text = LoadingText::default();
        let settings = game::adjustment::Adjustment::new(
            game::PlayOptions::default(),
            game::adjustment::ControlRoles::default(),
            TimeUs(0),
            12_000,
        )
        .snapshot();
        let mut s = LifetimeState::new(1, TimeUs(0), &text, None, Some(settings));
        let first = s.apply(LoadInput::Stage(Stage::Chart));
        assert_eq!((first.seq, first.settings), (1, Some(settings)));
        assert_eq!(s.apply(LoadInput::BankComplete).settings, Some(settings));
        assert_eq!(s.restart(TimeUs(5)).settings, Some(settings));
        let none = LifetimeState::new(2, TimeUs(0), &text, None, None)
            .apply(LoadInput::Stage(Stage::Chart));
        assert_eq!(none.settings, None);
    }

    /// A lifetime's first publication carries the chosen chart's tempos,
    /// which a loading frame's speed readouts project from on the frame
    /// that publication is drawn on.
    #[test]
    fn the_first_publication_carries_the_chosen_tempos() {
        let bpm = bms_model::Tempo::from_milli(120_000).unwrap();
        let tempo = bms_model::TempoMeta {
            initial: bpm,
            min: bpm,
            max: bpm,
            speed: bms_model::Speed::NORMAL,
        };
        let text = LoadingText {
            chart: ChosenChart {
                tempo: Some(tempo),
                ..ChosenChart::default()
            },
            ..LoadingText::default()
        };
        let first = LifetimeState::new(1, TimeUs(0), &text, None, None)
            .apply(LoadInput::Stage(Stage::Chart));
        assert_eq!((first.seq, first.chart.tempo), (1, Some(tempo)));
    }

    /// Every publication carries the whole state under the next number:
    /// the origin, the descriptor until replaced, and the chart's fields
    /// with a revision that changes only with them.
    #[test]
    fn each_publication_is_the_whole_state() {
        let mut s = state();
        let first = s.apply(LoadInput::Stage(Stage::Chart));
        assert_eq!(
            (first.seq, first.origin, first.revision),
            (1, TimeUs(1_000), 1)
        );
        assert_eq!(first.chart.title.as_deref(), Some("B"));
        let hard = shown_gauge(&rules::tapestry(), 0);
        assert!(hard.is_some());
        assert_eq!(shown_gauge(&rules::tapestry(), 99), None);
        s.apply(LoadInput::Gauge(hard));
        let same = s.apply(LoadInput::Chart(ChosenChart {
            title: Some("B".to_owned()),
            ..ChosenChart::default()
        }));
        assert_eq!((same.seq, same.revision, same.gauge), (3, 1, hard));
        let changed = s.apply(LoadInput::Chart(ChosenChart {
            title: Some("B".to_owned()),
            artist: Some("b".to_owned()),
            ..ChosenChart::default()
        }));
        assert_eq!((changed.seq, changed.revision), (4, 2));
        let later = s.apply(LoadInput::BankComplete);
        assert_eq!((later.seq, later.revision, later.gauge), (5, 2, hard));
        assert_eq!(later.chart.artist.as_deref(), Some("b"));
        assert_eq!(later.origin, TimeUs(1_000));
        assert_eq!(s.lifetime(), 3);
    }
}
