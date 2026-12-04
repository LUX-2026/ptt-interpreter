use super::*;
use tokio::sync::broadcast::error::TryRecvError;

fn frame(ts: u64) -> AudioFrame {
    AudioFrame {
        samples: Arc::from(vec![0.0f32; 4]),
        sample_rate: 48_000,
        channels: 2,
        ts_mono_ns: ts,
        source: FrameSource::SystemMix,
    }
}
fn combo(key: &str) -> KeyCombo {
    KeyCombo {
        ctrl: true,
        alt: true,
        shift: false,
        cmd: false,
        key: key.into(),
    }
}

mod capture;
mod devices_hotkey;
mod misc;
mod perm_overlay_menu;
