//! 会前自检命令（U8 15b，spec/ipc/12-u8-ux-skeleton.md）：薄转发到 `preflight.rs`。

use ptt_core::AppError;
use tauri::State;

use crate::ipc::{AppState, Res};
use crate::preflight::{self, Loop, PreflightLoopback, PreflightReport};

/// 一屏红黄绿自检：只读、不弹授权框、不出声。
#[tauri::command]
#[specta::specta]
pub async fn preflight_run(state: State<'_, AppState>) -> Res<PreflightReport> {
    let cfg = state.services().config.get();
    let pack = state.services().model_roots.pack;
    let model_root = state.services().model_root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        let p = crate::platform::services();
        let inputs = preflight::collect(
            p,
            p.caps.system_audio_perm_precheck,
            crate::platform::audio_inventory(),
            crate::ipc_models::required_models_ok(&cfg, &model_root, pack),
            preflight::last_loopback(),
        );
        preflight::evaluate(&inputs, &cfg)
    })
    .await
    .map_err(|e| AppError::internal(format!("preflight_join:{e}")).into())
}

/// 送出通道回环。**`passive` 缺省 = `true`（V2 G23，D59）**：不写任何信号、不开任何输入流、不读回，只读写端指标 `vmic_stats`
/// 并观察约 1.5 秒，返回 `health`（`ok/device_error/stalled/underrun/unavailable`）与 `stats`；不因会话返回 `busy`；不做设备占用检测。
/// `passive:false` 才是旧"主动测试音"（真放测试音并从虚拟麦输入端检测；会议进行中返回 `busy`），仅旧细节页保留。
#[tauri::command]
#[specta::specta]
pub async fn preflight_loopback(
    state: State<'_, AppState>,
    audible: bool,
    passive: Option<bool>,
) -> Res<PreflightLoopback> {
    if passive.unwrap_or(true) {
        return Ok(passive_loopback(&state).await);
    }
    if state.snapshot().session_id.is_some() {
        return Ok(PreflightLoopback {
            result: "busy".into(),
            peak_dbfs: None,
            health: None,
            stats: None,
        });
    }
    let cfg = state.services().config.get();
    let pref = std::sync::Arc::new(std::sync::RwLock::new(
        crate::composition::platform_events::preferred_tts_out(&cfg),
    ));
    let r = tauri::async_runtime::spawn_blocking(move || {
        let p = crate::platform::services();
        let opener = crate::platform::vmic_opener();
        let hp = audible.then(|| crate::platform::headphone_opener(pref));
        preflight::run_loopback(p, &*opener, hp.as_deref())
    })
    .await
    .map_err(|e| AppError::internal(format!("preflight_loopback_join:{e}")))?;
    Ok(match r {
        Loop::Level(p) => PreflightLoopback {
            result: "level".into(),
            peak_dbfs: Some(f64::from(p)),
            health: None,
            stats: None,
        },
        Loop::Silent => PreflightLoopback {
            result: "silent".into(),
            peak_dbfs: None,
            health: None,
            stats: None,
        },
        Loop::NoDevice => PreflightLoopback {
            result: "no_device".into(),
            peak_dbfs: None,
            health: None,
            stats: None,
        },
    })
}

/// 被动写端健康的枚举字符串（`ok|device_error|stalled|underrun|unavailable`），供诊断体检复用同一判据。
pub(crate) async fn passive_health(state: &AppState) -> String {
    passive_loopback(state)
        .await
        .health
        .unwrap_or_else(|| "unavailable".into())
}

/// 被动写端健康（G23）：两次读 `vmic_stats`（间隔 [`crate::selftest::loopback::WINDOW_MS`]）后判定；与自测阶段②同一判据。
async fn passive_loopback(state: &AppState) -> PreflightLoopback {
    use crate::selftest::loopback::{judge, observe, WINDOW_MS};
    let Some(src) = state.services().vmic_stats.get().cloned() else {
        return PreflightLoopback {
            result: "passive".into(),
            peak_dbfs: None,
            health: Some("unavailable".into()),
            stats: None,
        };
    };
    let sample = move || Some(src());
    let (a, b) = observe(&sample, WINDOW_MS, WINDOW_MS, &|_, _| {}).await;
    let h = judge(a, b);
    PreflightLoopback {
        result: "passive".into(),
        peak_dbfs: None,
        health: Some(h.as_str().into()),
        stats: b.map(|s| crate::selftest::vmic_detail_of(&s)),
    }
}
