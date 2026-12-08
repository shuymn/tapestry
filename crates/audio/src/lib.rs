#![cfg_attr(not(windows), forbid(unsafe_code))]
#![cfg_attr(windows, deny(unsafe_code))]

mod bank;
mod clock;
mod engine;
mod loudness;
mod mixer;
mod output;
mod run;
mod seek;
mod sim;
mod system;
#[cfg(windows)]
#[allow(unsafe_code)]
mod wasapi;

pub use bank::{
    BankError, BankLimits, BankWarning, Cap, Conversion, Decoded, FileRead, FileRefusal, FileStamp,
    Found, FullWidth, LoadStats, MAX_RATE, MIN_RATE, PickBudget, Reuse, Sound, SoundBank, Speed,
    Stage, Stamper, Width, decode_one, load_bank, load_bank_at, load_bank_reporting,
    load_bank_reusing, load_bank_width, plan_conversion,
};
pub use clock::{MIX_CLOCK_REBASE_AFTER, MIX_CLOCK_WINDOW, MixClock};
pub use engine::{
    AudioEngine, ChartSounds, EngineError, Scheduled, ScheduledKind, SeekError, SoundCmd,
    StepReport,
};
pub use loudness::{
    ANALYSIS_VERSION, Analysis, AnalysisError, BLOCK_FRAMES, CEILING_LUFS, GATING_BLOCK_US,
    MEASUREMENT_DEPENDENCIES, MIXER_VERSION, Measurement, PEAK_CEILING_DBTP, SILENCE_DBFS, Step,
    TARGET_LUFS, normalization_gain, normalize_system_sound,
};
pub use mixer::{
    Channel, Gain, HEADROOM, InvalidGain, InvalidVolume, MAX_GAIN, MAX_PENDING_STARTS, MAX_VOICES,
    MAX_VOLUME, Mixer, SOFT_CLIP_KNEE, STEAL_FADE_MS, soft_clip,
};
pub use output::{AudioOutput, MAX_QUEUE_PERIODS, OutputError, RecordingOutput, Wake};
pub use run::{RunReport, run_audio};
pub use seek::{BgmSchedule, FrameLine, ScheduledSound, SeekPlan, SeekSource};
pub use sim::{Resume, SHIFT_HISTORY, SimConfig, SimDevice};
pub use system::{
    ApplyReport, BuiltIn, GenId, PREVIEW_FADE_US, PREVIEW_STARTS, PreviewStart, PreviewState,
    RESERVED_KINDS, RESTART_FLOOR_US, SYSTEM_INSTALLS, SYSTEM_KINDS, SYSTEM_RETURNS, SYSTEM_STARTS,
    SYSTEM_VOICES, SystemGeneration, SystemInstall, SystemKind, SystemSnapshot, SystemStart,
    SystemVoices,
};
#[cfg(windows)]
pub use wasapi::{
    EVENT_TIMEOUT_MS, EnginePeriods, Fallback, Grant, QUEUE_PERIODS, WakeTrace, WasapiError,
    WasapiShared, WasapiStats,
};

pub const CHANNELS: usize = 2;
