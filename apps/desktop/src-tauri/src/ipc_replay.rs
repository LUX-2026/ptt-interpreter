//! 离线回放命令（票 #135）。薄转发：业务在 `replay/`；返回值含识别/翻译文本，只交给界面，这里不写文本日志。

use ptt_core::{AppError, Config, ErrorCode};
use serde::{Deserialize, Serialize};
use tauri::State;
use tauri_plugin_dialog::DialogExt;

use crate::ipc::{AppErrorDto, AppState, Res};
use crate::replay::{
    ReplayCurrentDto, ReplayError, ReplayHub, ReplayMode, ReplayProbe, ReplayRunDto,
    ReplaySettings, ReplayStatusDto,
};

/// `replay_probe` 的返回。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct ReplayProbeDto {
    pub enabled: bool,
    pub reason: Option<String>,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
    /// 同一录音最近一次回放产出的 `.jsonl`（没有则 `null`）。
    pub latest_jsonl: Option<String>,
    /// 上面那个文件的修改时刻：诊断用，界面不显示。
    pub latest_jsonl_ms: Option<i64>,
}

impl From<ReplayProbe> for ReplayProbeDto {
    fn from(p: ReplayProbe) -> Self {
        Self {
            enabled: p.enabled,
            reason: p.reason.map(|r| r.code().to_string()),
            duration_ms: p.duration_ms,
            sample_rate: p.sample_rate,
            channels: p.channels,
            latest_jsonl: p.latest_jsonl.map(|l| l.display().to_string()),
            latest_jsonl_ms: p.latest_jsonl_ms,
        }
    }
}

fn hub(state: &AppState) -> Result<std::sync::Arc<ReplayHub>, AppErrorDto> {
    state.services().replay.get().cloned().ok_or_else(|| {
        AppError::with_detail(ErrorCode::Internal, "unavailable:replay".to_string()).into()
    })
}

fn mode_of(s: &str) -> Result<ReplayMode, AppErrorDto> {
    ReplayMode::parse(s).ok_or_else(|| {
        AppError::with_detail(ErrorCode::Internal, "invalid:replay_mode".to_string()).into()
    })
}

fn fail(e: ReplayError) -> AppErrorDto {
    let detail = e.detail_code().to_string();
    let mut dto: AppErrorDto = AppError::with_detail(ErrorCode::Internal, detail.clone()).into();
    dto.user_message = e.to_string();
    dto.detail = Some(detail);
    dto
}

fn settings_of(cfg: &Config) -> ReplaySettings {
    let n = |k: &str, d: i64| cfg.get_i64(k).unwrap_or(d);
    ReplaySettings {
        src_lang: cfg.get_str("lang.peer").unwrap_or("en").to_string(),
        dst_lang: cfg.get_str("lang.mine").unwrap_or("zh").to_string(),
        context_turns: ctx_turns_of(n("llm.tasks.translate.ctx_turns", 8)),
        context_max_chars: usize::try_from(n("llm.tasks.translate.ctx_max_chars", 1200).max(100))
            .unwrap_or(1200)
            .clamp(100, 4000),
    }
}

/// `ctx_turns` 的合法区间是 0..=20（`spec/config.schema.json`）；0 是明确关掉上下文，
/// 不能悄悄抬成 1，否则第二句起会把上一句塞进翻译请求。
fn ctx_turns_of(v: i64) -> usize {
    usize::try_from(v.clamp(0, 20)).unwrap_or(8)
}

/// 打开系统文件框，只选一个 `.wav`；取消返回 `null`。只做选择，不探活、不写文件。
#[tauri::command]
#[specta::specta]
pub async fn replay_pick_wav(app: tauri::AppHandle) -> Res<Option<String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter("WAV", &["wav"])
        .pick_file(move |picked| {
            let _ = tx.send(picked);
        });
    let picked = rx.await.map_err(|_| {
        AppErrorDto::from(AppError::with_detail(
            ErrorCode::Internal,
            "unavailable:replay".to_string(),
        ))
    })?;
    Ok(picked
        .and_then(|p| p.into_path().ok())
        .map(|p| p.display().to_string()))
}

/// 判一段录音能否回放（只读）。`mode` 决定是否要求 `transcript`。
#[tauri::command]
#[specta::specta]
pub fn replay_probe(
    state: State<'_, AppState>,
    path: String,
    mode: String,
    transcript: Option<String>,
) -> Res<ReplayProbeDto> {
    let mode = mode_of(&mode)?;
    let hub = hub(&state)?;
    Ok(hub
        .probe(
            std::path::PathBuf::from(path),
            transcript.map(std::path::PathBuf::from),
            mode,
        )
        .into())
}

/// 启动一次离线回放；后台线程执行，返回运行 id 与输出路径。
#[tauri::command]
#[specta::specta]
pub fn replay_start(
    state: State<'_, AppState>,
    path: String,
    mode: String,
    transcript: Option<String>,
) -> Res<ReplayRunDto> {
    let mode = mode_of(&mode)?;
    let hub = hub(&state)?;
    let settings = settings_of(&state.services().config.get());
    hub.start(
        std::path::PathBuf::from(path),
        mode,
        transcript.map(std::path::PathBuf::from),
        settings,
    )
    .map_err(fail)
}

/// 现在有没有在跑的回放（窗口关掉重开也能回到运行视图）。
#[tauri::command]
#[specta::specta]
pub fn replay_current(state: State<'_, AppState>) -> Res<ReplayCurrentDto> {
    Ok(hub(&state)?.current())
}

/// 回放进度与最近逐句结果。
#[tauri::command]
#[specta::specta]
pub fn replay_status(state: State<'_, AppState>, run_id: String) -> Res<ReplayStatusDto> {
    hub(&state)?.status(&run_id).map_err(fail)
}

/// 请求在下一句边界停止；已产出的结果保留。
#[tauri::command]
#[specta::specta]
pub fn replay_cancel(state: State<'_, AppState>, run_id: String) -> Res<()> {
    hub(&state)?.cancel(&run_id).map_err(fail)
}

/// 从 `interrupted` 的 `next_index` 续跑。
#[tauri::command]
#[specta::specta]
pub fn replay_resume(state: State<'_, AppState>, run_id: String) -> Res<ReplayRunDto> {
    hub(&state)?.resume(&run_id).map_err(fail)
}

/// 结束一段中断的回放（不删产物，入口回到「从 WAV 文件重跑…」）。
#[tauri::command]
#[specta::specta]
pub fn replay_abandon(state: State<'_, AppState>, run_id: String) -> Res<()> {
    hub(&state)?.abandon(&run_id).map_err(fail)
}

/// 丢弃回放产物（不删原录音/原转写）。
#[tauri::command]
#[specta::specta]
pub fn replay_discard(state: State<'_, AppState>, run_id: String) -> Res<()> {
    hub(&state)?.discard(&run_id).map_err(fail)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::ctx_turns_of;

    /// `ctx_turns` 的合法区间是 0..=20；0 必须原样传下去（不是 1）。
    #[test]
    fn ctx_turns_keeps_the_config_range_including_zero() {
        assert_eq!(ctx_turns_of(0), 0);
        assert_eq!(ctx_turns_of(8), 8);
        assert_eq!(ctx_turns_of(20), 20);
        assert_eq!(ctx_turns_of(-3), 0);
        assert_eq!(ctx_turns_of(99), 20);
    }
}
