//! 自测命令（V2-8a-1，G22/G46；契约 spec/ipc/15、07 §D3）：薄转发到 `selftest::service`。
//! `selftest_start` **第一行**调用 `AppState::selftest_gate()`（1C-b）：全停期间返回 `rejected:'stopped'`。

use ptt_core::AppError;
use tauri::State;

use crate::ipc::{AppErrorDto, AppState, Res};
use crate::selftest::service::TRIGGERS;
use crate::selftest::{OutputDeviceDto, SelfTestResult, SelftestStartResult};

/// 开始一次自测（单例：已有运行中则 `joined=true` 返回其 `run_id`）。**不写虚拟麦、不开新输入流、不需要人配合。**
/// `trigger`：`manual|wizard|device|meeting|resume|wake|error`（只影响是否弹窗与节流，不改变做什么）。
#[tauri::command]
#[specta::specta]
pub fn selftest_start(state: State<'_, AppState>, trigger: String) -> Res<SelftestStartResult> {
    start_inner(&state, &trigger)
}

/// 命令内层（可测）。
pub fn start_inner(state: &AppState, trigger: &str) -> Res<SelftestStartResult> {
    if let Err(why) = state.selftest_gate() {
        return Ok(SelftestStartResult {
            run_id: None,
            joined: None,
            rejected: Some(why.into()),
        });
    }
    if !TRIGGERS.contains(&trigger) {
        return Err(AppError::internal(format!("selftest_trigger:{trigger}")).into());
    }
    let Some(svc) = state.services().selftest.get() else {
        return Err(AppErrorDto::not_ready("selftest_start"));
    };
    let (run_id, joined) = svc.start(trigger);
    Ok(SelftestStartResult {
        run_id: Some(run_id),
        joined: joined.then_some(true),
        rejected: None,
    })
}

/// 取消运行中的自测（仅向导"以后再说"使用）：不产出结果、不发 `selftest_done`、不存盘。
#[tauri::command]
#[specta::specta]
pub fn selftest_cancel(state: State<'_, AppState>, run_id: String) -> Res<()> {
    if let Some(svc) = state.services().selftest.get() {
        svc.cancel(&run_id);
    }
    Ok(())
}

/// 上次自测结果（`state.json selftest.last`）；没有 = `null`。
#[tauri::command]
#[specta::specta]
pub fn selftest_last_get(state: State<'_, AppState>) -> Res<Option<SelfTestResult>> {
    Ok(state.services().selftest.get().and_then(|s| s.last()))
}

/// 自测的人话解释（每阶段：测了什么 / 依据 / 结果与原因 / 要不要你配合 + 一键动作；顶部“发生了什么→为什么→你要做什么”）。
/// 只读：事实现读自引擎同一个事实接口，不写设备、不开流、不联网。
#[tauri::command]
#[specta::specta]
pub fn selftest_explain(
    state: State<'_, AppState>,
) -> Res<crate::selftest::explain::SelftestExplain> {
    let Some(svc) = state.services().selftest.get() else {
        return Err(AppErrorDto::not_ready("selftest_explain"));
    };
    Ok(svc.explain())
}

/// 系统默认输出设备（G46，只读；**不提供 set**：D43 不自动改系统声音输出）。读不到设备清单/没有默认输出 = `null`。
#[tauri::command]
#[specta::specta]
pub fn output_device_get() -> Res<Option<OutputDeviceDto>> {
    Ok(crate::selftest::real_env::default_output(
        crate::platform::audio_inventory(),
    ))
}

/// [改回]（V2-8c，07 §D1b `device_fallback_notice`）：所选麦克风被拔掉后应用已回落到别的设备，原设备回来了 → 用户点按钮才切回。
/// **自动修复从不调用本命令**（"不由自测主动切换设备"，D43）；没发生切换（没在回落/PTT 录音中）= `false`。
#[tauri::command]
#[specta::specta]
pub fn selftest_device_revert(state: State<'_, AppState>) -> Res<bool> {
    Ok(state
        .services()
        .selftest
        .get()
        .is_some_and(|s| s.device_revert()))
}
