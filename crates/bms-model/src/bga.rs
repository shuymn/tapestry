use std::fmt;
use std::sync::Arc;

use crate::TimeUs;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BgaImage {
    pub id: u16,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BgaImageId(pub u16);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BgaEvent {
    pub time: TimeUs,
    pub image: Option<BgaImageId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PoorSequence {
    pub time: TimeUs,
    pub frames: Box<[Option<BgaImageId>]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BgaPart {
    Images,
    Base,
    Layer,
    Poor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BgaError {
    Unsorted { part: BgaPart, index: usize },
    UnknownImage { part: BgaPart, index: usize },
    EmptySequence { index: usize },
}

impl fmt::Display for BgaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsorted { part, index } => write!(f, "BGA {part:?} entry {index} out of order"),
            Self::UnknownImage { part, index } => {
                write!(f, "BGA {part:?} entry {index} names no definition")
            }
            Self::EmptySequence { index } => write!(f, "BGA poor sequence {index} has no frame"),
        }
    }
}

impl std::error::Error for BgaError {}

const MAX_ID: u16 = 36 * 36 - 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartBga(Arc<BgaData>);

#[derive(Debug, PartialEq, Eq)]
struct BgaData {
    images: Vec<BgaImage>,
    base: Vec<BgaEvent>,
    layer: Vec<BgaEvent>,
    poor: Vec<PoorSequence>,
}

impl ChartBga {
    pub fn new(
        images: Vec<BgaImage>,
        base: Vec<BgaEvent>,
        layer: Vec<BgaEvent>,
        poor: Vec<PoorSequence>,
    ) -> Result<Self, BgaError> {
        if let Some(index) = images
            .iter()
            .enumerate()
            .position(|(i, image)| image.id > MAX_ID || i > 0 && images[i - 1].id >= image.id)
        {
            return Err(BgaError::Unsorted {
                part: BgaPart::Images,
                index,
            });
        }
        let known =
            |image: Option<BgaImageId>| image.is_none_or(|i| usize::from(i.0) < images.len());
        for (part, events) in [(BgaPart::Base, &base), (BgaPart::Layer, &layer)] {
            for (index, event) in events.iter().enumerate() {
                if index > 0 && event.time < events[index - 1].time {
                    return Err(BgaError::Unsorted { part, index });
                }
                if !known(event.image) {
                    return Err(BgaError::UnknownImage { part, index });
                }
            }
        }
        for (index, sequence) in poor.iter().enumerate() {
            if index > 0 && sequence.time < poor[index - 1].time {
                return Err(BgaError::Unsorted {
                    part: BgaPart::Poor,
                    index,
                });
            }
            if sequence.frames.is_empty() {
                return Err(BgaError::EmptySequence { index });
            }
            if !sequence.frames.iter().all(|&f| known(f)) {
                return Err(BgaError::UnknownImage {
                    part: BgaPart::Poor,
                    index,
                });
            }
        }
        Ok(Self(Arc::new(BgaData {
            images,
            base,
            layer,
            poor,
        })))
    }

    #[must_use]
    pub fn images(&self) -> &[BgaImage] {
        &self.0.images
    }

    #[must_use]
    pub fn image(&self, id: BgaImageId) -> Option<&BgaImage> {
        self.0.images.get(usize::from(id.0))
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn base(&self) -> &[BgaEvent] {
        &self.0.base
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn layer(&self) -> &[BgaEvent] {
        &self.0.layer
    }

    #[must_use]
    #[deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]
    pub fn poor(&self) -> &[PoorSequence] {
        &self.0.poor
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(id: u16) -> BgaImage {
        BgaImage {
            id,
            name: format!("{id}.bmp"),
        }
    }

    fn event(time: i64, image: Option<u16>) -> BgaEvent {
        BgaEvent {
            time: TimeUs(time),
            image: image.map(BgaImageId),
        }
    }

    #[test]
    fn new_refuses_what_consumers_cannot_walk() {
        let ok = ChartBga::new(
            vec![image(1), image(2)],
            vec![event(0, Some(0)), event(0, None), event(5, Some(1))],
            vec![],
            vec![PoorSequence {
                time: TimeUs(3),
                frames: vec![None, Some(BgaImageId(1))].into(),
            }],
        )
        .unwrap();
        assert_eq!(ok.image(BgaImageId(1)).map(|i| i.id), Some(2));
        assert_eq!(ok.base().len(), 3);
        assert_eq!(
            ChartBga::new(vec![image(2), image(2)], vec![], vec![], vec![]),
            Err(BgaError::Unsorted {
                part: BgaPart::Images,
                index: 1
            })
        );
        assert_eq!(
            ChartBga::new(vec![image(MAX_ID + 1)], vec![], vec![], vec![]),
            Err(BgaError::Unsorted {
                part: BgaPart::Images,
                index: 0
            })
        );
        assert_eq!(
            ChartBga::new(vec![], vec![], vec![event(2, None), event(1, None)], vec![]),
            Err(BgaError::Unsorted {
                part: BgaPart::Layer,
                index: 1
            })
        );
        assert_eq!(
            ChartBga::new(vec![image(1)], vec![event(0, Some(1))], vec![], vec![]),
            Err(BgaError::UnknownImage {
                part: BgaPart::Base,
                index: 0
            })
        );
        let empty = PoorSequence {
            time: TimeUs(0),
            frames: Box::new([]),
        };
        assert_eq!(
            ChartBga::new(vec![], vec![], vec![], vec![empty]),
            Err(BgaError::EmptySequence { index: 0 })
        );
    }
}
