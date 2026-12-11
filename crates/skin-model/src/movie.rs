pub const MAX_MOVIES: usize = 2;

pub const SLOTS: usize = 4;

pub const CHART_SLOTS: [usize; 2] = [2, 3];

pub const MAX_MOVIE_PIXELS: u64 = crate::media::MAX_PIXELS;

#[derive(Debug)]
pub enum MovieRefusal {
    Missing(crate::RootError),
    OverCap,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum MovieShow {
    #[default]
    Nothing,
    Frame {
        uv: [f32; 4],
        layer: u16,
        size: [u32; 2],
        bt601: bool,
        full: bool,
        chroma: crate::media::ChromaLocation,
    },
    Lost,
}

pub type MovieShows = [MovieShow; SLOTS];
