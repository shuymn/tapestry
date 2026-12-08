use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use bms_model::Speed;
use chart_transform::LaneOption;
use replay::verify::VerifyError;
use replay::{DecodeError, DecodeLimits, EndStatus, PlayRecord, PlayType};
use rules::RulePreset;

use crate::error::IoFailure;
use crate::save::{LinkCount, is_link, write_atomic};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReplaySlot(u8);

impl ReplaySlot {
    pub const ALL: [Self; 4] = [Self(1), Self(2), Self(3), Self(4)];

    #[must_use]
    pub const fn new(number: u8) -> Option<Self> {
        match number {
            1..=4 => Some(Self(number)),
            _ => None,
        }
    }

    #[must_use]
    pub const fn number(self) -> u8 {
        self.0
    }

    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize - 1
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SlotState {
    #[default]
    Empty,
    Held,
    Saved,
}

impl SlotState {
    #[must_use]
    pub const fn held(self) -> bool {
        !matches!(self, Self::Empty)
    }
}

pub type SlotStates = [SlotState; 4];

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SlotError {
    #[error("slot {0} is empty")]
    Empty(u8),
    #[error("{} is a link", .0.display())]
    Link(PathBuf),
    #[error("{} is not a file", .0.display())]
    NotAFile(PathBuf),
    #[error("the record is larger than {0} bytes")]
    TooLarge(usize),
    #[error("the slot cannot be read or written")]
    Io(#[source] IoFailure),
    #[error("the record cannot be decoded")]
    Decode(#[source] DecodeError),
    #[error("the record cannot be played back")]
    Verify(#[source] VerifyError),
    #[error("the record is another chart's")]
    OtherChart,
    #[error("the record is not a full play at 1x")]
    NotFullPlay,
    #[error("the record did not play to the end")]
    NotPlayedToEnd,
    #[error("the record's input is incomplete")]
    Incomplete,
}

impl From<io::Error> for SlotError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Playback {
    pub slot: ReplaySlot,
    pub record: PlayRecord,
    pub preset: RulePreset,
    pub transform: LaneOption,
}

impl Playback {
    #[must_use]
    pub const fn seed(&self) -> u64 {
        self.record.chart.random_seed
    }

    #[must_use]
    pub fn plays(&self, chart: &bms_model::ChartIdentity) -> bool {
        let recorded = &self.record.chart.identity;
        chart.sha256 == recorded.sha256
            && chart.resolved_hash == recorded.resolved_hash
            && chart.played_hash == recorded.played_hash
    }

    pub fn configure(
        &self,
        config: &mut crate::SessionConfig,
        parts: &mut crate::Parts,
    ) -> Result<(), crate::SessionError> {
        if config.autoplay.is_some() {
            return Err(crate::SessionError::ReplayInAutoplay);
        }
        if self.record.start.opened_at != bms_model::TimeUs(-config.lead_in.0) {
            return Err(crate::SessionError::ReplayLeadIn);
        }
        config.seed = self.seed();
        config.speed = Speed::NORMAL;
        parts.seeds = Box::new(RecordSeed(self.seed()));
        parts.transform = Box::new(self.transform);
        parts.assist = self.record.assist;
        parts.records = None;
        Ok(())
    }

    #[must_use]
    pub fn feed_bytes(&self) -> usize {
        let record = &self.record;
        let sources = record.devices.sources.len();
        let (held, events) = (record.start.held.len(), record.events.len());
        let copy = events
            .saturating_mul(size_of::<eval::PhysicalInputEvent>())
            .saturating_add(
                held.saturating_mul(size_of::<(eval::SourceId, eval::ControlId, i32)>()),
            );
        let queues = sources
            .saturating_mul(queue_capacity(record))
            .saturating_mul(size_of::<eval::PhysicalInputEvent>());
        copy.saturating_add(queues)
            .saturating_add(input::ScriptedInput::log_bytes(sources, held, events))
    }

    #[must_use]
    pub fn inputs(&self) -> usize {
        self.record
            .events
            .len()
            .saturating_add(self.record.start.held.len())
    }
}

#[must_use]
pub fn queue_capacity(record: &PlayRecord) -> usize {
    let mut counts = vec![0_usize; record.devices.sources.len()];
    let sources = record
        .start
        .held
        .iter()
        .map(|h| h.0)
        .chain(record.events.iter().map(|e| e.source));
    for source in sources {
        if let Some(n) = counts.get_mut(source.index()) {
            *n += 1;
        }
    }
    counts.into_iter().max().unwrap_or(0)
}

#[derive(Clone, Copy, Debug)]
struct RecordSeed(u64);

impl crate::SeedSource for RecordSeed {
    fn take(&mut self) -> u64 {
        self.0
    }
}

#[derive(Clone, Debug)]
pub struct ReplaySlots {
    dir: PathBuf,
    links: LinkCount,
}

impl ReplaySlots {
    #[must_use]
    pub fn new(dir: PathBuf, links: LinkCount) -> Self {
        Self { dir, links }
    }

    fn folder(&self, chart: &[u8; 32]) -> PathBuf {
        let hex: String = chart.iter().map(|b| format!("{b:02x}")).collect();
        self.dir.join(hex)
    }

    #[must_use]
    pub fn path(&self, chart: &[u8; 32], slot: ReplaySlot) -> PathBuf {
        self.folder(chart)
            .join(format!("slot-{}.tprl", slot.number()))
    }

    fn refuse_links(&self, paths: &[&Path]) -> Result<(), SlotError> {
        for &p in paths {
            if is_link(p, self.links)? {
                return Err(SlotError::Link(p.to_owned()));
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn states(&self, chart: &[u8; 32]) -> SlotStates {
        let folder = self.folder(chart);
        if self.refuse_links(&[&self.dir, &folder]).is_err() {
            return SlotStates::default();
        }
        ReplaySlot::ALL.map(|slot| {
            let path = self.path(chart, slot);
            let regular = fs::symlink_metadata(&path).is_ok_and(|m| m.is_file())
                && is_link(&path, self.links).is_ok_and(|l| !l);
            if regular {
                SlotState::Held
            } else {
                SlotState::Empty
            }
        })
    }

    pub fn save(&self, chart: &[u8; 32], slot: ReplaySlot, bytes: &[u8]) -> Result<(), SlotError> {
        let folder = self.folder(chart);
        let path = self.path(chart, slot);
        self.refuse_links(&[&self.dir, &folder])?;
        fs::create_dir_all(&folder)?;
        self.refuse_links(&[&self.dir, &folder, &path])?;
        if fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()) {
            return Err(SlotError::NotAFile(path));
        }
        write_atomic(&path, bytes)?;
        Ok(())
    }

    pub fn read(&self, chart: &[u8; 32], slot: ReplaySlot) -> Result<Playback, SlotError> {
        let folder = self.folder(chart);
        let path = self.path(chart, slot);
        self.refuse_links(&[&self.dir, &folder, &path])?;
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(SlotError::Empty(slot.number()));
            }
            Err(e) => return Err(e.into()),
        };
        if !meta.is_file() {
            return Err(SlotError::NotAFile(path));
        }
        let limits = DecodeLimits::STANDARD;
        let limit = limits.max_compressed;
        let mut bytes = Vec::new();
        File::open(&path)?
            .take(u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1))
            .read_to_end(&mut bytes)?;
        if bytes.len() > limit {
            return Err(SlotError::TooLarge(limit));
        }
        let record = replay::decode(&bytes, &limits).map_err(SlotError::Decode)?;
        playback(slot, record, chart)
    }
}

pub fn playback(
    slot: ReplaySlot,
    record: PlayRecord,
    chart: &[u8; 32],
) -> Result<Playback, SlotError> {
    let preset = replay::verify::check_record(&record).map_err(SlotError::Verify)?;
    if record.chart.identity.sha256 != *chart {
        return Err(SlotError::OtherChart);
    }
    if record.play_type != PlayType::Full || record.speed != Speed::NORMAL {
        return Err(SlotError::NotFullPlay);
    }
    if record.status.end != EndStatus::PlayedToEnd {
        return Err(SlotError::NotPlayedToEnd);
    }
    if record.status.incomplete.any() {
        return Err(SlotError::Incomplete);
    }
    let recorded = &record.chart.transform;
    let Some(transform) = LaneOption::of(&recorded.id, recorded.version) else {
        return Err(SlotError::Verify(VerifyError::UnknownTransform {
            id: recorded.id.clone(),
            version: recorded.version,
        }));
    };
    Ok(Playback {
        slot,
        record,
        preset,
        transform,
    })
}
