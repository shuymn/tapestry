#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

#[cfg(feature = "dev-tools")]
use crate::observation::{ElementObservation, Outcome};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Quad {
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
    pub pivot: [f32; 2],
    pub angle: f32,
    pub layer: u16,
    pub filter: Filter,
}

const _: () = assert!(std::mem::size_of::<Quad>() == 64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    Linear,
    Nearest,
    NearestBase,
    Bga,
    BgaLayer,
    Movie {
        sampling: MovieSampling,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MovieSampling(u8);

impl MovieSampling {
    #[must_use]
    pub const fn new(bt601: bool, full: bool, chroma: crate::media::ChromaLocation) -> Self {
        #[expect(clippy::cast_possible_truncation, reason = "at most 6")]
        let site = chroma.word() as u8;
        Self(bt601 as u8 | (full as u8) << 1 | site << 2)
    }

    #[must_use]
    pub const fn bt601(self) -> bool {
        self.0 & 1 != 0
    }

    #[must_use]
    pub const fn full(self) -> bool {
        self.0 & 2 != 0
    }

    #[must_use]
    pub const fn chroma(self) -> crate::media::ChromaLocation {
        match crate::media::ChromaLocation::of((self.0 >> 2) as u64) {
            Some(c) => c,
            None => crate::media::ChromaLocation::Centre,
        }
    }
}

impl std::fmt::Debug for MovieSampling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MovieSampling")
            .field("bt601", &self.bt601())
            .field("full", &self.full())
            .field("chroma", &self.chroma())
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    Alpha,
    Add,
    /// The destination's colour multiplied by the quad's straight colour,
    /// texel times tint; the alpha takes no part and the destination's
    /// stays (`skin/Skin.java:663` at `0.8.9`, `GL_ZERO, GL_SRC_COLOR`).
    /// A quad of alpha 0 is not pushed.
    Multiply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipId(pub u16);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunKey {
    pub blend: Blend,
    pub clip: Option<ClipId>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipRect([f32; 4]);

impl ClipRect {
    #[must_use]
    pub fn new(rect: [f32; 4]) -> Option<Self> {
        let [.., w, h] = rect;
        (rect.iter().all(|v| v.is_finite()) && w > 0.0 && h > 0.0).then_some(Self(rect))
    }

    #[must_use]
    pub fn rect(self) -> [f32; 4] {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Run {
    pub key: RunKey,
    pub clip_rect: Option<ClipRect>,
    pub start: u32,
    pub end: u32,
}

#[derive(Debug)]
pub struct QuadBatch {
    quads: Vec<Quad>,
    runs: Vec<Run>,
    quad_cap: u32,
    run_cap: u32,
    own: (u32, u32),
    all: (u32, u32),
    dropped: u32,
    movies: [bool; crate::movie::SLOTS],
    #[cfg(feature = "dev-tools")]
    observations: Vec<ElementObservation>,
    #[cfg(feature = "dev-tools")]
    observing: bool,
    #[cfg(feature = "dev-tools")]
    observations_dropped: u32,
    #[cfg(feature = "dev-tools")]
    observation_end: Option<u32>,
}

fn reserve(n: u32) -> (usize, u32) {
    usize::try_from(n).map_or((0, 0), |c| (c, n))
}

impl QuadBatch {
    #[must_use]
    pub fn with_capacity(quads: u32, runs: u32) -> Self {
        Self::with_reserve(quads, runs, 0, 0)
    }

    #[must_use]
    pub fn with_reserve(quads: u32, runs: u32, reserved_quads: u32, reserved_runs: u32) -> Self {
        let (quad_len, quad_all) = reserve(quads.saturating_add(reserved_quads));
        let (run_len, run_all) = reserve(runs.saturating_add(reserved_runs));
        let own = (quads.min(quad_all), runs.min(run_all));
        Self {
            quads: Vec::with_capacity(quad_len),
            runs: Vec::with_capacity(run_len),
            quad_cap: own.0,
            run_cap: own.1,
            own,
            all: (quad_all, run_all),
            dropped: 0,
            movies: [false; crate::movie::SLOTS],
            #[cfg(feature = "dev-tools")]
            observations: Vec::with_capacity(crate::MAX_ELEMENTS),
            #[cfg(feature = "dev-tools")]
            observing: false,
            #[cfg(feature = "dev-tools")]
            observations_dropped: 0,
            #[cfg(feature = "dev-tools")]
            observation_end: None,
        }
    }

    pub fn clear(&mut self) {
        self.quads.clear();
        self.runs.clear();
        (self.quad_cap, self.run_cap) = self.own;
        self.dropped = 0;
        self.movies = [false; crate::movie::SLOTS];
        #[cfg(feature = "dev-tools")]
        {
            self.observations.clear();
            self.observing = false;
            self.observations_dropped = 0;
            self.observation_end = None;
        }
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn observe(&mut self, element: u32) {
        self.observing = self.observations.len() < self.observations.capacity();
        if !self.observing {
            self.observations_dropped = self.observations_dropped.saturating_add(1);
            return;
        }
        let quad_start = self.len();
        self.observations.push(ElementObservation {
            element,
            quad_start,
            outcome: Outcome::Sampled,
            value: None,
            choice: None,
            t: None,
            age: None,
        });
    }

    #[cfg(feature = "dev-tools")]
    fn observing(&mut self) -> Option<&mut ElementObservation> {
        if self.observing {
            self.observations.last_mut()
        } else {
            None
        }
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn observed(&mut self, outcome: Outcome) {
        if let Some(o) = self.observing() {
            o.outcome = outcome;
        }
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn observed_time(&mut self, t: i64) {
        if let Some(o) = self.observing() {
            o.t = Some(bms_model::TimeUs(t));
        }
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn observed_age(&mut self, age: Option<i64>) {
        if let Some(o) = self.observing() {
            o.age = age.map(bms_model::TimeUs);
        }
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn observed_value(&mut self, value: i64) {
        if let Some(o) = self.observing() {
            o.value = Some(value);
        }
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn observed_choice(&mut self, choice: Option<u32>) {
        if let Some(o) = self.observing() {
            o.choice = choice;
        }
    }

    #[cfg(feature = "dev-tools")]
    pub(crate) fn end_observations(&mut self) {
        self.observing = false;
        self.observation_end = Some(self.len());
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub fn observations(&self) -> &[ElementObservation] {
        &self.observations
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn observations_dropped(&self) -> u32 {
        self.observations_dropped
    }

    #[cfg(feature = "dev-tools")]
    #[must_use]
    pub const fn observation_end(&self) -> Option<u32> {
        self.observation_end
    }

    pub fn open_reserve(&mut self) {
        (self.quad_cap, self.run_cap) = self.all;
    }

    #[must_use]
    pub const fn capacity(&self) -> (u32, u32) {
        self.own
    }

    #[must_use]
    pub const fn total_capacity(&self) -> (u32, u32) {
        self.all
    }

    fn len(&self) -> u32 {
        self.runs.last().map_or(0, |r| r.end)
    }

    fn drop_one(&mut self) -> bool {
        self.count_drop();
        false
    }

    pub(crate) fn count_drop(&mut self) {
        self.dropped = self.dropped.saturating_add(1);
    }

    /// Adds `quad` with `key` and no clip rect, extending the last run when
    /// its key is equal and it has no clip rect. Returns `false` and counts
    /// the quad as dropped when the quad list is full, or when it needs a
    /// new run and the run list is full. A [`Blend::Multiply`] quad whose
    /// alpha is not above 0 is accepted and not held, taking no capacity:
    /// the source draws nothing of alpha 0 (`skin/SkinObject.java:623-625`
    /// at `0.8.9`), and multiplying by its colour would.
    pub fn push(&mut self, key: RunKey, quad: Quad) -> bool {
        self.push_in(key, None, quad)
    }

    pub fn push_clipped(&mut self, key: RunKey, quad: Quad, rect: ClipRect) -> bool {
        self.push_in(key, Some(rect), quad)
    }

    fn push_in(&mut self, key: RunKey, clip_rect: Option<ClipRect>, quad: Quad) -> bool {
        let [.., alpha] = quad.color;
        if key.blend == Blend::Multiply && (alpha.is_nan() || alpha <= 0.0) {
            return true;
        }
        let len = self.len();
        if len >= self.quad_cap {
            return self.drop_one();
        }
        match self.runs.last_mut() {
            Some(run) if run.key == key && run.clip_rect == clip_rect => run.end = len + 1,
            _ => {
                let runs_full = u32::try_from(self.runs.len()).map_or(true, |n| n >= self.run_cap);
                if runs_full {
                    return self.drop_one();
                }
                self.runs.push(Run {
                    key,
                    clip_rect,
                    start: len,
                    end: len + 1,
                });
            }
        }
        self.quads.push(quad);
        true
    }

    #[must_use]
    pub fn quads(&self) -> &[Quad] {
        &self.quads
    }

    #[must_use]
    pub fn runs(&self) -> &[Run] {
        &self.runs
    }

    #[must_use]
    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    pub fn push_movie(&mut self, slot: usize, push: impl FnOnce(&mut Self)) {
        let before = self.len();
        push(self);
        if self.len() > before
            && let Some(m) = self.movies.get_mut(slot)
        {
            *m = true;
        }
    }

    #[must_use]
    pub const fn movies(&self) -> [bool; crate::movie::SLOTS] {
        self.movies
    }

    #[must_use]
    pub fn is_full(&self) -> bool {
        self.len() >= self.quad_cap
    }
}
