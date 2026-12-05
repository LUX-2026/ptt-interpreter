//! 平台抽象层（spec/platform-abstraction.md）。仅 trait、公共类型与 mock，不含系统 API。

mod channel;
pub mod contract;
pub mod default_input;
pub mod device_events;
pub mod fs_perm;
pub mod hotkey_logic;
pub mod meeting;
pub mod mic_routes;
#[cfg(feature = "mock")]
pub mod mock;
pub mod notice;
pub mod output_apps;
pub mod perm_probe;
pub mod power_logic;
mod traits;
mod types;
pub mod unsupported;
pub mod vmic_guide;

pub use channel::*;
pub use default_input::{
    resolve_saved, virtual_device, AutoDefaultInput, DefaultObserved, SavedDefaultInput,
    SavedDefaultInputStore,
};
pub use mic_routes::{merge, AppMicRoute, AppMicState, MicRoutingFacts, ProcessReader, RunningApp};
pub use perm_probe::{
    probe_system_audio, verify_system_audio, ProbeMode, SystemAudioPermProbe, TapProbe,
    TccPreflight,
};
pub use traits::*;
pub use types::*;
