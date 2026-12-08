#![cfg_attr(not(windows), forbid(unsafe_code))]
#![cfg_attr(windows, deny(unsafe_code))]

pub mod activity;
mod adjust;
mod autoplay;
pub mod cadence;
mod capture;
mod gate;
pub mod hid;
mod menu;
pub mod pad;
mod queue;
pub mod raw;
mod scripted;
mod sources;
mod time;
#[cfg(windows)]
#[allow(unsafe_code)]
mod win;

use bms_model::TimeUs;

pub use activity::{
    ActivityRead, ActivityRecord, Ingress, READ_TRIES, Section, SectionValue, Writing,
};
pub use adjust::{
    ADJUST_QUEUE, AdjustmentBindings, AdjustmentReceiver, AdjustmentTap, GatePhase, GateState,
    Hold, HoldLatch, MAX_TAPPED, PanelLevel, Panels, PresentationFocus, RESERVED, StartGate,
    TapControl, TapError, TapEvent, TapObservation, WINDOW_KEYS, WindowKeyEvent, WindowKeyReceiver,
    WindowKeys, adjustment_queue, window_keys,
};
pub use autoplay::{AUTOPLAY_DEVICE, AutoplayInput, TimeOverflow, autoplay, autoplay_count};
pub use cadence::{Phase, WakeReport};
pub use capture::{Capture, Watched};
pub use gate::{Admit, DeviceId, FocusGate, FocusLatch, Packet};
pub use menu::{
    MENU_QUEUE, MENU_REPEAT_DELAY, MENU_REPEAT_INTERVAL, MenuAction, MenuBindings, MenuEvent,
    MenuReceiver, MenuTap, menu_queue,
};
pub use pad::{PadCommand, PadMeaning, PadPost, PadScene};
pub use queue::{Overflow, SourceReader, SourceWriter, source_queue};
pub use scripted::{Action, REPLAY_DEVICES, ScriptItem, ScriptedInput, declared_axes};
pub use sources::{Arrival, ConfigError, DeviceKind, SOURCE_LIMIT, SourceConfig, SourceSet};
pub use time::{Percentile, QpcFrequency, WAKE_HISTOGRAM_LIMIT, WakeHistogram, qpc_to_us};
#[cfg(all(windows, feature = "dev-tools"))]
pub use win::ClockHold;
#[cfg(windows)]
pub use win::{
    ClockedThread, CollectionInfo, InputError, InputThread, QpcClock, Waker, controller_layouts,
    hid_usages, keyboard_target,
};

pub trait InputAdapter: Send {
    fn poll(&mut self, now: TimeUs, sources: &mut SourceSet);
}
