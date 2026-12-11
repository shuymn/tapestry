use std::path::Path;

use bms_model::{Chart, ChartProfile, Speed};
use bms_parser::{LoadError, LoadOptions, WarningKind};
pub use chart_transform::{ChartTransform, Passthrough, TransformId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ingested {
    pub chart: Chart,
    pub labels: ChartLabels,
    pub profile: ChartProfile,
    pub warnings: Vec<String>,
    pub seeded: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChartLabels {
    pub title: String,
    pub subtitle: String,
    pub artist: String,
    pub subartist: String,
    pub genre: String,
    pub playlevel: String,
    pub difficulty: String,
    pub bga: bool,
    pub stagefile: String,
    pub backbmp: String,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IngestError {
    #[error("the chart cannot be loaded")]
    Load(#[source] LoadError),
}

pub trait ChartIngest: Sync {
    fn accepts(&self, path: &Path) -> bool;
    fn max_bytes(&self) -> usize;
    fn ingest(
        &self,
        bytes: &[u8],
        dir: &Path,
        seed: u64,
        speed: Speed,
    ) -> Result<Ingested, IngestError>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BmsIngest;

impl ChartIngest for BmsIngest {
    fn accepts(&self, path: &Path) -> bool {
        path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
            ["bms", "bme", "bml"]
                .iter()
                .any(|x| e.eq_ignore_ascii_case(x))
        })
    }

    fn max_bytes(&self) -> usize {
        LoadOptions::default().limits.max_file_bytes
    }

    fn ingest(
        &self,
        bytes: &[u8],
        dir: &Path,
        seed: u64,
        speed: Speed,
    ) -> Result<Ingested, IngestError> {
        let opts = LoadOptions {
            seed,
            speed,
            ..LoadOptions::default()
        };
        let loaded = bms_parser::load_bms(bytes, dir, &opts).map_err(IngestError::Load)?;
        let l = loaded.labels;
        Ok(Ingested {
            labels: ChartLabels {
                title: loaded.chart.meta.title.clone(),
                subtitle: l.subtitle,
                artist: l.artist,
                subartist: l.subartist,
                genre: l.genre,
                playlevel: l.playlevel,
                difficulty: l.difficulty,
                bga: l.bga,
                stagefile: l.stagefile,
                backbmp: l.backbmp,
            },
            chart: loaded.chart,
            profile: loaded.profile,
            warnings: loaded
                .warnings
                .iter()
                .filter(|w| w.kind != WarningKind::MissingSoundFile)
                .map(|w| format!("{w:?}"))
                .collect(),
            seeded: loaded.seeded,
        })
    }
}
