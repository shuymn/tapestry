#![deny(clippy::expect_used, clippy::indexing_slicing, clippy::unwrap_used)]

use bms_model::{Chart, TimeUs};
use eval::{JudgeEvent, Section};
use game::PlayView;
use skin_model::{
    AppReadouts, BuildError, Canvas, ChartText, CoverSettings, Fit, FrameReadouts, LaneView,
    Layout, LoadState, LoadingGauge, PlayContext,
};

use crate::{Gpu, MAX_SPRITES, SpriteBatch};

const _: () = assert!(game::readouts::READOUT_MAX == skin_model::READOUT_MAX);

#[derive(Clone, Copy, Debug)]
pub struct FrameInput<'a> {
    pub now: TimeUs,
    pub display_offset: TimeUs,
    pub state_us: i64,
    pub screen_us: i64,
    pub lanes: LaneView,
    pub readouts: FrameReadouts,
    pub view: &'a PlayView,
    pub effects: &'a [JudgeEvent],
    pub gauge: usize,
    pub overlay: &'a [&'a str],
    pub target: [u32; 2],
    pub turntable: i32,
    pub app: AppReadouts,
}

#[derive(Clone, Copy, Debug)]
pub struct LoadingFrame<'a> {
    pub lifetime: u64,
    pub now: TimeUs,
    pub load: LoadState,
    pub target: [u32; 2],
    pub layout: &'a Layout,
    pub lanes: LaneView,
    pub covers: CoverSettings,
    pub display_offset: TimeUs,
    pub fix_hispeed: u8,
    pub readouts: skin_model::LoadingReadouts,
    pub gauge: Option<LoadingGauge>,
    pub play_level: Option<i32>,
    pub difficulty: Option<u8>,
    pub bga: Option<bool>,
    pub length: Option<TimeUs>,
    pub remaining: Option<TimeUs>,
    pub score: Option<skin_model::LoadingScore>,
    pub autoplay: bool,
    pub lane_option: u8,
    pub text: u64,
    pub turntable: i32,
    pub app: AppReadouts,
}

impl<'a> LoadingFrame<'a> {
    #[must_use]
    pub const fn model(&self) -> skin_model::LoadingFrame<'a> {
        skin_model::LoadingFrame {
            difficulty: self.difficulty,
            bga: self.bga,
            length: self.length,
            remaining: self.remaining,
            score: self.score,
            autoplay: self.autoplay,
            lane_option: self.lane_option,
            app: self.app,
            now: self.now,
            load: self.load,
            target: self.target,
            layout: self.layout,
            turntable: self.turntable,
            lanes: self.lanes,
            covers: self.covers,
            display_offset: self.display_offset,
            fix_hispeed: self.fix_hispeed,
            readouts: self.readouts,
            gauge: self.gauge,
            play_level: self.play_level,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AttemptInput<'a> {
    pub chart: &'a Chart,
    pub context: &'a PlayContext<'a>,
    pub text: &'a ChartText<'a>,
    pub target: [u32; 2],
}

impl AttemptInput<'_> {
    #[must_use]
    pub const fn section(&self) -> Option<&Section> {
        match self.context.attempt {
            skin_model::Attempt::Full { .. } => None,
            skin_model::Attempt::Section(s) => Some(s),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{reason}")]
pub struct SkinError {
    pub reason: String,
}

pub trait PlaySkin: Send {
    #[cfg(feature = "dev-tools")]
    fn display_list(
        &self,
        batch: &skin_model::QuadBatch,
        clips: &crate::ClipTable,
    ) -> Option<skin_model::DisplayList> {
        let _ = (batch, clips);
        None
    }

    fn prepare(&mut self, gpu: &Gpu, a: &AttemptInput<'_>) -> Result<(), SkinError>;

    fn load_chart(&mut self, chart: &Chart, section: Option<&Section>) -> Result<(), SkinError> {
        let _ = (chart, section);
        Ok(())
    }

    fn build(&mut self, f: &FrameInput<'_>, out: &mut SpriteBatch) -> Result<(), BuildError>;

    fn set_chart_images(&mut self, _table: skin_model::chart_image::ChartTable) {}

    fn set_chart_live(&mut self, _live: Option<skin_model::chart_image::ChartKey>) {}

    fn set_bga_images(&mut self, _table: std::sync::Arc<skin_model::bga::BgaTable>) {}

    fn set_bga_live(&mut self, _live: Option<skin_model::bga::BgaKey>) {}

    fn set_movies(&mut self, _movies: skin_model::movie::MovieShows) {}

    fn set_chart_videos(&mut self, _videos: skin_model::bga::ChartVideos) {}

    fn capacity(&self) -> u32 {
        MAX_SPRITES as u32
    }

    fn run_capacity(&self) -> u32 {
        self.capacity()
    }

    fn attempt_bytes(&self) -> u64 {
        0
    }

    fn canvas(&self, target: [u32; 2]) -> Canvas {
        Canvas::new(target, Fit::Fixed)
    }

    fn enter_loading(&mut self, lifetime: u64) {
        let _ = lifetime;
    }

    fn build_loading(
        &mut self,
        f: &LoadingFrame<'_>,
        out: &mut SpriteBatch,
    ) -> Result<(), BuildError> {
        let _ = (f, out);
        Ok(())
    }
}

#[must_use]
pub const fn cover_settings(s: &game::adjustment::PresentationSnapshot) -> CoverSettings {
    let covers = s.options.covers();
    CoverSettings {
        cover: covers.sudden.amount,
        lift: covers.lift.amount,
        hidden: covers.hidden.amount,
        cover_enabled: covers.sudden.on,
        lift_enabled: covers.lift.on,
        hidden_enabled: covers.hidden.on,
        adjusting: s.adjusting,
    }
}

#[cfg(test)]
mod tests {
    use game::adjustment::{
        Adjustment, ControlId, ControlRoles, Event, NoTempo, Observation, Role,
    };
    use game::{Cover, Covers, HiSpeedSettings, PlayOptions};

    use super::cover_settings;
    use bms_model::TimeUs;

    #[test]
    fn adjusting_follows_start_or_select_held_in_the_snapshot() {
        let covers = Covers {
            sudden: Cover {
                amount: 250,
                on: true,
            },
            lift: Cover {
                amount: 100,
                on: false,
            },
            hidden: Cover::default(),
        };
        let options = PlayOptions::new(HiSpeedSettings::default(), covers).unwrap();
        let mut roles = ControlRoles::default();
        roles.set(ControlId(0), Role::Start);
        roles.set(ControlId(1), Role::Select);
        let mut a = Adjustment::new(options, roles, TimeUs(-1_000_000), 0);
        let at = |t, seq, event| Observation {
            time: TimeUs(t),
            seq,
            event,
        };
        let c = cover_settings(&a.snapshot());
        assert!(!c.adjusting);
        assert_eq!(
            (c.cover, c.cover_enabled, c.lift, c.lift_enabled),
            (250, true, 100, false)
        );
        a.observe(at(10, 0, Event::Press(ControlId(1))), &NoTempo);
        assert!(cover_settings(&a.snapshot()).adjusting, "SELECT held");
        a.observe(at(20, 1, Event::Release(ControlId(1))), &NoTempo);
        a.observe(at(30, 2, Event::Press(ControlId(0))), &NoTempo);
        assert!(cover_settings(&a.snapshot()).adjusting, "START held");
        a.observe(at(40, 3, Event::Release(ControlId(0))), &NoTempo);
        assert!(!cover_settings(&a.snapshot()).adjusting);
    }
}
