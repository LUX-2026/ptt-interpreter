//! 系统翻译（Apple Translation）IPC：`system_mt_status` / `system_mt_prepare`（spec/ipc/01）。
//!
//! 薄转发：语言对从 `lang.mine` → `lang.peer` 解析成系统框架语言码，调用平台 `SystemMt`；
//! 三态、下载确认与失败语义见 `spec/translation-system-mt.md`。日志不记文本。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use ptt_core::{AppError, Config, ErrorCode};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::State;

use crate::ipc::{AppErrorDto, AppState, Res};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SystemMtPairDto {
    pub src: String,
    pub dst: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SystemMtStatusDto {
    /// 双向合并态：`installed`（两个方向都装好）| `supported`（至少一个方向缺包）| `unsupported`
    pub state: String,
    /// 发言方向（`lang.mine` → `lang.peer`）。
    pub pair: SystemMtPairDto,
    /// 发言方向的独立状态（`state` 是双向合并态，供旧界面与总判断使用）。
    pub forward_state: String,
    /// 旁听方向（`lang.peer` → `lang.mine`）的独立状态：语言包按方向判定，只查一个方向会让旁听逐句报缺包。
    pub reverse_state: String,
    pub reverse_pair: SystemMtPairDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SystemMtPrepareDto {
    /// `installed` | `cancelled` | `unsupported` | `failed`
    pub outcome: String,
    pub state: SystemMtStatusDto,
}

fn pair(cfg: &Config) -> (String, String) {
    let mine = cfg.get_str("lang.mine").unwrap_or("zh").to_string();
    let peer = cfg.get_str("lang.peer").unwrap_or("en").to_string();
    (mine, peer)
}

fn to_dto(st: ptt_platform::SystemMtStatus) -> SystemMtStatusDto {
    SystemMtStatusDto {
        state: st.state.as_str().to_string(),
        pair: SystemMtPairDto {
            src: st.src,
            dst: st.dst,
        },
        forward_state: String::new(),
        reverse_state: String::new(),
        reverse_pair: SystemMtPairDto {
            src: String::new(),
            dst: String::new(),
        },
    }
}

/// 双向合并态：只有两个方向都装好才算 `installed`；任一方向不支持就整体 `unsupported`。
fn combine_state(forward: &str, reverse: &str) -> &'static str {
    if forward == "unsupported" || reverse == "unsupported" {
        "unsupported"
    } else if forward == "installed" && reverse == "installed" {
        "installed"
    } else {
        "supported"
    }
}

fn dto_from(
    forward: ptt_platform::SystemMtStatus,
    reverse: ptt_platform::SystemMtStatus,
) -> SystemMtStatusDto {
    let mut dto = to_dto(forward);
    let state = combine_state(&dto.state, reverse.state.as_str());
    dto.forward_state = dto.state.clone();
    dto.reverse_state = reverse.state.as_str().to_string();
    dto.reverse_pair = SystemMtPairDto {
        src: reverse.src,
        dst: reverse.dst,
    };
    dto.state = state.to_string();
    dto
}

/// prepare 结果按「不可重试 > 可重试 > 取消 > 成功」合并，界面只需一条结论。
fn outcome_rank(o: ptt_platform::SystemMtPrepareOutcome) -> u8 {
    match o {
        ptt_platform::SystemMtPrepareOutcome::Installed => 0,
        ptt_platform::SystemMtPrepareOutcome::Cancelled => 1,
        ptt_platform::SystemMtPrepareOutcome::Failed => 2,
        ptt_platform::SystemMtPrepareOutcome::Unsupported => 3,
    }
}

async fn status_pair(
    mt: &dyn ptt_platform::SystemMt,
    mine: &str,
    peer: &str,
) -> Result<(ptt_platform::SystemMtStatus, ptt_platform::SystemMtStatus), AppErrorDto> {
    let forward = ptt_translate::system_mt::status(mt, mine, peer)
        .await
        .map_err(|e| AppErrorDto::from(e.to_app_error()))?;
    let reverse = ptt_translate::system_mt::status(mt, peer, mine)
        .await
        .map_err(|e| AppErrorDto::from(e.to_app_error()))?;
    Ok((forward, reverse))
}

fn system_mt_of(state: &AppState) -> std::sync::Arc<dyn ptt_platform::SystemMt> {
    state
        .services()
        .system_mt
        .get()
        .cloned()
        .unwrap_or_else(|| crate::platform::services().system_mt.clone())
}

#[tauri::command]
#[specta::specta]
pub async fn system_mt_status(state: State<'_, AppState>) -> Res<SystemMtStatusDto> {
    let cfg = state.services().config.get();
    let (mine, peer) = pair(&cfg);
    let mt = system_mt_of(&state);
    let (forward, reverse) = status_pair(mt.as_ref(), &mine, &peer).await?;
    Ok(dto_from(forward, reverse))
}

/// 同一时刻只允许一个 `system_mt_prepare`；重入返回 `rejected:system_mt_busy`。
/// 系统确认框长时间无人应答时 60 s 后自动放开，避免永久 busy（P3）。
const PREPARE_BUSY_TIMEOUT: Duration = Duration::from_secs(60);

/// `None` = 空闲；`Some(gen)` = 当前持有者代号（用于避免旧看门狗/旧 guard 误清新持有者）。
static PREPARE_HOLDER: Mutex<Option<u64>> = Mutex::new(None);
static PREPARE_NEXT_GEN: AtomicU64 = AtomicU64::new(1);

struct BusyGuard {
    gen: u64,
}

impl BusyGuard {
    fn acquire() -> Option<Self> {
        Self::acquire_within(PREPARE_BUSY_TIMEOUT)
    }

    /// `timeout` 后自动释放（测试可缩短；生产 60 s）。
    fn acquire_within(timeout: Duration) -> Option<Self> {
        let gen = {
            let mut slot = PREPARE_HOLDER
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if slot.is_some() {
                return None;
            }
            let gen = PREPARE_NEXT_GEN.fetch_add(1, Ordering::SeqCst);
            *slot = Some(gen);
            gen
        };
        tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            let mut slot = PREPARE_HOLDER
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if *slot == Some(gen) {
                *slot = None;
            }
        });
        Some(Self { gen })
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        let mut slot = PREPARE_HOLDER
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *slot == Some(self.gen) {
            *slot = None;
        }
    }
}

fn outcome_str(o: ptt_platform::SystemMtPrepareOutcome) -> &'static str {
    match o {
        ptt_platform::SystemMtPrepareOutcome::Installed => "installed",
        ptt_platform::SystemMtPrepareOutcome::Cancelled => "cancelled",
        ptt_platform::SystemMtPrepareOutcome::Unsupported => "unsupported",
        ptt_platform::SystemMtPrepareOutcome::Failed => "failed",
    }
}

#[tauri::command]
#[specta::specta]
pub async fn system_mt_prepare(state: State<'_, AppState>) -> Res<SystemMtPrepareDto> {
    let Some(_busy) = BusyGuard::acquire() else {
        return Err(AppErrorDto::from(AppError::with_detail(
            ErrorCode::Internal,
            "rejected:system_mt_busy",
        )));
    };
    let cfg = state.services().config.get();
    let (mine, peer) = pair(&cfg);
    let mt = system_mt_of(&state);
    // 两个方向都要准备：只装发言方向会让旁听方向逐句报 `E_TR_SYSMT_PACK`。
    // 先查后装，系统一次下载若同时装好两个方向，就不会再弹第二次确认。
    let mut worst = ptt_platform::SystemMtPrepareOutcome::Installed;
    for (src, dst) in [(&mine, &peer), (&peer, &mine)] {
        let st = ptt_translate::system_mt::status(mt.as_ref(), src, dst)
            .await
            .map_err(|e| AppErrorDto::from(e.to_app_error()))?;
        match st.state {
            ptt_platform::SystemMtState::Installed => continue,
            ptt_platform::SystemMtState::Unsupported => {
                worst = ptt_platform::SystemMtPrepareOutcome::Unsupported;
                break;
            }
            ptt_platform::SystemMtState::Supported => {}
        }
        let (outcome, _) = ptt_translate::system_mt::prepare(mt.as_ref(), src, dst)
            .await
            .map_err(|e| AppErrorDto::from(e.to_app_error()))?;
        if outcome_rank(outcome) > outcome_rank(worst) {
            worst = outcome;
        }
        if outcome != ptt_platform::SystemMtPrepareOutcome::Installed {
            break;
        }
    }
    let (forward, reverse) = status_pair(mt.as_ref(), &mine, &peer).await?;
    let st = dto_from(forward, reverse);
    Ok(SystemMtPrepareDto {
        outcome: outcome_str(worst).to_string(),
        state: st,
    })
}

/// 系统翻译错误横幅的「重试」（票 19 遗留②，`spec/ipc/01a`）：`direction` = `listen` | `speak`，
/// `utt_id` 省略 = 旁听队列里所有失败句。幂等；重复点击不叠加重试。
#[tauri::command]
#[specta::specta]
pub async fn retry_system_mt(
    state: State<'_, AppState>,
    direction: String,
    utt_id: Option<u64>,
) -> Res<()> {
    retry_system_mt_of(state.services(), &direction, utt_id).await
}

pub(crate) async fn retry_system_mt_of(
    svc: &crate::composition::Services,
    direction: &str,
    utt_id: Option<u64>,
) -> Res<()> {
    use crate::listen::RetrySystemMtReply;
    match direction {
        "listen" => {
            let Some(listen) = svc.listen_replay.get() else {
                return Err(AppErrorDto::rejected(
                    "not_in_session",
                    "旁听还没在运行，先开始记录再用这句的「重试」",
                ));
            };
            match listen.retry_system_mt(utt_id).await {
                RetrySystemMtReply::Accepted => Ok(()),
                RetrySystemMtReply::NotInSession => Err(AppErrorDto::rejected(
                    "not_in_session",
                    "开始记录后才能补译这句话",
                )),
                RetrySystemMtReply::NoFailedSentence => Err(AppErrorDto::rejected(
                    "no_failed_sentence",
                    "这句现在不需要重试",
                )),
            }
        }
        "speak" => {
            let Some(rt) = svc.speak.get() else {
                return Err(AppErrorDto::unavailable(
                    "speak",
                    crate::ipc::SPEAK_UNAVAILABLE_MSG,
                ));
            };
            let Some(id) = utt_id else {
                return Err(AppErrorDto::rejected(
                    "no_failed_sentence",
                    "发言方向重试需要指定句 id",
                ));
            };
            let Some(ctx) = rt.handle.retry_ctx(id) else {
                return Err(AppErrorDto::rejected(
                    "no_failed_sentence",
                    "这句现在不需要重试",
                ));
            };
            crate::speak::commands::retry_failed(rt, ctx);
            Ok(())
        }
        _ => Err(AppErrorDto::rejected(
            "direction_invalid",
            "重试方向只能是 listen 或 speak",
        )),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use ptt_platform::{SystemMtPrepareOutcome, SystemMtState, SystemMtStatus};

    fn status(state: SystemMtState) -> SystemMtStatus {
        SystemMtStatus {
            state,
            src: "zh-Hans".into(),
            dst: "en".into(),
        }
    }

    #[test]
    fn status_dto_covers_all_three_states() {
        for (s, want) in [
            (SystemMtState::Installed, "installed"),
            (SystemMtState::Supported, "supported"),
            (SystemMtState::Unsupported, "unsupported"),
        ] {
            let dto = to_dto(status(s));
            assert_eq!(dto.state, want);
            assert_eq!(dto.pair.src, "zh-Hans");
            assert_eq!(dto.pair.dst, "en");
        }
    }

    #[test]
    fn combined_state_requires_both_directions() {
        assert_eq!(combine_state("installed", "installed"), "installed");
        assert_eq!(combine_state("installed", "supported"), "supported");
        assert_eq!(combine_state("supported", "installed"), "supported");
        assert_eq!(combine_state("installed", "unsupported"), "unsupported");
        assert_eq!(combine_state("unsupported", "installed"), "unsupported");
    }

    #[test]
    fn dto_keeps_each_direction_state() {
        let d = dto_from(
            status(SystemMtState::Supported),
            status(SystemMtState::Installed),
        );
        assert_eq!(d.state, "supported");
        assert_eq!(d.forward_state, "supported");
        assert_eq!(d.reverse_state, "installed");
        assert_eq!(d.reverse_pair.src, "zh-Hans");
    }

    #[test]
    fn prepare_dto_covers_all_four_outcomes() {
        for (o, want) in [
            (SystemMtPrepareOutcome::Installed, "installed"),
            (SystemMtPrepareOutcome::Cancelled, "cancelled"),
            (SystemMtPrepareOutcome::Unsupported, "unsupported"),
            (SystemMtPrepareOutcome::Failed, "failed"),
        ] {
            assert_eq!(outcome_str(o), want);
        }
    }

    #[tokio::test]
    async fn busy_guard_rejects_reentry_and_auto_releases() {
        let first = BusyGuard::acquire_within(Duration::from_millis(20));
        assert!(first.is_some(), "首次获取必须成功");
        assert!(
            BusyGuard::acquire_within(Duration::from_secs(1)).is_none(),
            "重入必须被拒绝"
        );
        // 系统确认框不答：看门狗到点释放。
        tokio::time::sleep(Duration::from_millis(50)).await;
        let second = BusyGuard::acquire_within(Duration::from_secs(1));
        assert!(second.is_some(), "超时后必须自动释放");
        // 旧 guard 的 Drop 不得误清新的持有者。
        drop(first);
        assert!(
            BusyGuard::acquire_within(Duration::from_secs(1)).is_none(),
            "新持有者仍在，重入应被拒绝"
        );
        drop(second);
        let third = BusyGuard::acquire_within(Duration::from_secs(1));
        assert!(third.is_some(), "释放后可再次获取");
        drop(third);
    }

    /// 票 19 遗留②：重试命令的三种明确错误码（方向非法 / 旁听不在会话 / 发言未装配）。
    #[tokio::test]
    async fn retry_system_mt_errors_are_explicit_and_not_silent() {
        let svc = crate::composition::Services::in_memory();
        let e = retry_system_mt_of(&svc, "diag", None).await.unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("rejected:direction_invalid"));

        let e = retry_system_mt_of(&svc, "listen", None).await.unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("rejected:not_in_session"));

        let e = retry_system_mt_of(&svc, "speak", Some(1))
            .await
            .unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("unavailable:speak"));
    }
}
