#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Host {
    Play,
    Outside {
        allowed: Vec<bool>,
        page: Option<usize>,
    },
}

#[derive(Clone, Debug)]
pub struct FrameInputs {
    fields: Vec<i32>,
    timers: Vec<i32>,
    state_us: i64,
    host: Host,
    score: Option<[i32; 3]>,
    round_start: bool,
}

impl FrameInputs {
    pub fn new(fields: &[i32], timers: &[i32], state_us: i64) -> Self {
        Self {
            fields: fields.to_vec(),
            timers: timers.to_vec(),
            state_us,
            host: Host::Play,
            score: None,
            round_start: false,
        }
    }

    #[must_use]
    pub fn starting_round(mut self, first: bool) -> Self {
        self.round_start = first;
        self
    }

    pub fn starts_round(&self) -> bool {
        self.round_start
    }

    #[must_use]
    pub fn with_score(mut self, score: Option<[i32; 3]>) -> Self {
        self.score = score;
        self
    }

    pub fn score(&self) -> Option<[i32; 3]> {
        self.score
    }

    pub fn outside(fields: &[i32], allowed: Vec<bool>, page: Option<usize>, state_us: i64) -> Self {
        Self {
            fields: fields.to_vec(),
            timers: Vec::new(),
            state_us,
            host: Host::Outside { allowed, page },
            score: None,
            round_start: false,
        }
    }

    pub fn fields(&self) -> &[i32] {
        &self.fields
    }

    pub fn timers(&self) -> &[i32] {
        &self.timers
    }

    pub fn state_us(&self) -> i64 {
        self.state_us
    }

    pub fn host(&self) -> &Host {
        &self.host
    }

    pub fn is_play(&self) -> bool {
        self.host == Host::Play
    }
}
