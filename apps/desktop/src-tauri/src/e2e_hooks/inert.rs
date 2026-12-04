//! 缺省构建：全部钩子为空实现（编译后不含任何 `PTT_E2E_*` 字符串）。

use super::StubOutcome;
use crate::ipc_events::UiOut;
use ptt_translate::TranslateRequest;

#[inline]
pub const fn enabled() -> bool {
    false
}
#[inline]
pub const fn auto_selftest_suppressed() -> bool {
    false
}
#[inline]
pub fn tts_out_override() -> Option<String> {
    None
}
#[inline]
pub fn record_ui(_out: &UiOut) {}
#[inline]
pub fn note_tts_engine(_lang: &str, _engine: &str) {}
#[inline]
pub fn notify_listen_ready(_asr: bool, _draft: bool) {}
#[inline]
pub fn install(_app: &tauri::AppHandle) {}
#[inline]
pub fn wrap_services(s: ptt_platform::PlatformServices) -> ptt_platform::PlatformServices {
    s
}
#[inline]
pub fn stub_translate(_req: &TranslateRequest) -> Option<StubOutcome> {
    None
}
