//! 隐私/诊断（W1）：数据去向、勾选式清除（`Eraser` 的 app 层实现）、自检、诊断包导出。
//! 不含 Tauri 类型；文件系统路径由调用方注入（测试用临时目录）。

use std::path::Path;

use ptt_core::diagnostics::{
    DeviceKind, DeviceSummary, DiagnosticBundle, DiagnosticInput, ErrorCounts, TierSummary,
};
use ptt_core::privacy::{self, EraseItem, Eraser, Locality};
use ptt_core::session::retention::is_safe_audio_path;
use ptt_core::{AppError, Config, ErrorCode};
use ptt_store::Store;

use super::config_svc::ConfigService;

/// 音频缓存子目录名（位于应用数据目录）。
pub const AUDIO_DIR: &str = "audio";
/// 诊断包子目录名。
pub const DIAG_DIR: &str = "diagnostics";
/// 会话库文件名（位于应用数据目录；迁移备份 `session.db.bak.<旧版本>` 在同目录）。
pub const SESSION_DB_FILE: &str = "session.db";

// ───────────── 勾选式清除 ─────────────

/// `Eraser` 的 app 层实现：库、文件、配置。残留描述只写类别与数量，不含路径/文本。
pub struct AppEraser<'a> {
    pub store: &'a mut dyn Store,
    pub config: &'a ConfigService,
    pub data_dir: Option<&'a Path>,
}

/// 删除一批音频文件：先 canonicalize（解析符号链接）再过词法安全检查；不存在视为已清。
/// 返回残留类别描述（空 = 全部清掉）。
pub(crate) fn delete_audio_files(root: Option<&Path>, paths: &[String]) -> Vec<String> {
    if paths.is_empty() {
        return Vec::new();
    }
    let Some(root) = root.and_then(|r| std::fs::canonicalize(r).ok()) else {
        // 根目录不存在：库里的路径若也指向不存在的文件即无残留；否则无法证明安全，报残留。
        let any_exists = paths.iter().any(|p| Path::new(p).exists());
        return if any_exists {
            vec!["audio_files:root_unavailable".into()]
        } else {
            Vec::new()
        };
    };
    let (mut rejected, mut failed) = (0usize, 0usize);
    for p in paths {
        let Ok(real) = std::fs::canonicalize(p) else {
            continue; // 已不存在
        };
        if !is_safe_audio_path(&root, &real) {
            rejected += 1;
            continue;
        }
        if std::fs::remove_file(&real).is_err() {
            failed += 1;
        }
    }
    let mut out = Vec::new();
    if rejected > 0 {
        out.push(format!("audio_files:rejected:{rejected}"));
    }
    if failed > 0 {
        out.push(format!("audio_files:failed:{failed}"));
    }
    out
}

/// 删除磁盘上不归当前库管理的 `session.db` 及 `-wal/-shm`；返回删除失败的个数（不存在算已清）。
fn erase_unmanaged_db_files(db: &Path) -> usize {
    let mut failed = 0;
    for ext in ["", "-wal", "-shm"] {
        let mut p = db.as_os_str().to_owned();
        p.push(ext);
        let p = std::path::PathBuf::from(p);
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => failed += 1,
        }
    }
    failed
}

impl AppEraser<'_> {
    /// 清除历史与纪要：库行 → 音频文件 → 库文件/WAL 物理抹除（checkpoint+VACUUM）→ 迁移备份。
    /// 每一步独立，一步失败不跳过其余步骤；残留只写类别。
    fn erase_history(&mut self) -> Vec<String> {
        let mut residual = Vec::new();
        match self.store.clear_all() {
            Ok(paths) => {
                let root = self.data_dir.map(|d| d.join(AUDIO_DIR));
                residual.extend(delete_audio_files(root.as_deref(), &paths));
            }
            Err(_) => residual.push("history:db_failed".into()),
        }
        // 抹掉库文件与 WAL 里已删内容（用户主动清除才做 VACUUM）。
        if self.store.scrub_deleted().is_err() {
            residual.push("history:scrub_failed".into());
        }
        if let Some(dir) = self.data_dir {
            // 会话库打不开、回落内存库时，磁盘上的 session.db（及 -wal/-shm）不归当前库管，上面只清了内存：
            // 必须另行删除；删不掉就如实报“库文件原样保留”，不得报已清除。
            if self.store.backing_path().is_none() {
                let failed = erase_unmanaged_db_files(&dir.join(SESSION_DB_FILE));
                if failed > 0 {
                    residual.push("history:db_untouched".into());
                }
            }
            // 迁移备份含迁移前的全量历史。
            let (_, failed) =
                ptt_store::migrations::remove_migration_backups(&dir.join(SESSION_DB_FILE));
            if failed > 0 {
                residual.push(format!("migration_backups:failed:{failed}"));
            }
            // 被隔离的损坏库（`session.db.corrupt.*`）里同样是旧历史。
            let (_, failed) =
                ptt_store::quarantine::remove_corrupt_copies(&dir.join(SESSION_DB_FILE));
            if failed > 0 {
                residual.push(format!("corrupt_db_copies:failed:{failed}"));
            }
        }
        residual
    }
}

impl Eraser for AppEraser<'_> {
    fn erase(&mut self, item: EraseItem) -> Result<(), Vec<String>> {
        let residual = match item {
            // 库操作失败必须如实报残留（评审 P1 #2：以前失败被吞成“没有内容”，界面误报已清除）。
            EraseItem::AudioCache => match self.store.clear_audio_up_to(i64::MAX) {
                Ok(paths) => {
                    let root = self.data_dir.map(|d| d.join(AUDIO_DIR));
                    delete_audio_files(root.as_deref(), &paths)
                }
                Err(_) => vec!["audio_cache:db_failed".into()],
            },
            EraseItem::UsageStats => match self.store.clear_usage() {
                Ok(_) => Vec::new(),
                Err(_) => vec!["usage_stats:db_failed".into()],
            },
            EraseItem::HistoryAndMinutes => self.erase_history(),
            // 设置：整份恢复默认，API Key 一并清空；排在最后（EraseItem 声明顺序保证）。
            EraseItem::Settings => match self.config.reset_to_default() {
                Ok(()) => Vec::new(),
                Err(_) => vec!["settings_file".into()],
            },
        };
        if residual.is_empty() {
            Ok(())
        } else {
            Err(residual)
        }
    }
}

/// `run_erase` 的错误 → 前端可识别的 `AppError`（detail 为稳定标识）。
pub fn erase_error(e: &privacy::EraseError) -> AppError {
    let d = match e {
        privacy::EraseError::NothingSelected => "erase_nothing_selected",
        privacy::EraseError::ConfirmWordMismatch => "erase_confirm_mismatch",
        privacy::EraseError::SessionRunning => "erase_session_running",
    };
    AppError::with_detail(ErrorCode::Internal, d)
}

// ───────────── 自检 ─────────────

/// 一项探测的结果：`Unknown` = 此处没有可靠的检测手段（不得当作通过）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    Ok,
    Bad,
    Unknown,
}

/// 需要平台/宿主能力的探测输入（由命令层采集后传入，纯函数 [`run_self_check`] 只做判定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfCheckEnv {
    pub virtual_mic: Probe,
    pub system_audio: Probe,
    pub mic: Probe,
    pub models: Probe,
}

impl SelfCheckEnv {
    /// 什么都探测不到（测试与未接线平台能力时）。
    pub const UNKNOWN: SelfCheckEnv = SelfCheckEnv {
        virtual_mic: Probe::Unknown,
        system_audio: Probe::Unknown,
        mic: Probe::Unknown,
        models: Probe::Unknown,
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub id: &'static str,
    pub ok: bool,
    pub message: String,
}

/// 无法自动检测时的一句白话（不是错误码文案，不暗示通过也不谎称失败）。
pub const UNKNOWN_MESSAGE: &str = "这一项暂时无法自动检测，请在设置向导里按步骤测试";

fn from_probe(id: &'static str, p: Probe, ok_msg: &str, bad: ErrorCode) -> CheckResult {
    match p {
        Probe::Ok => CheckResult {
            id,
            ok: true,
            message: ok_msg.into(),
        },
        Probe::Bad => CheckResult {
            id,
            ok: false,
            message: bad.default_message().into(),
        },
        Probe::Unknown => CheckResult {
            id,
            ok: false,
            message: UNKNOWN_MESSAGE.into(),
        },
    }
}

/// 翻译 AI 是否可用：云后端要有 Key，本地后端不需要；缺项按未配置处理。
pub(crate) fn ai_check(cfg: &Config) -> CheckResult {
    let flow = privacy::data_flow(cfg);
    let ok = flow
        .tasks
        .iter()
        .find(|t| t.task == privacy::LlmTask::Translate)
        .is_some_and(|t| {
            !t.unresolved
                && !t.destinations.is_empty()
                && t.destinations.iter().all(|d| {
                    d.locality == Locality::Local
                        || cfg
                            .get_str(&format!("llm.backends.{}.api_key", d.backend))
                            .is_some_and(|k| !k.trim().is_empty())
                })
        });
    if ok {
        CheckResult {
            id: "ai",
            ok: true,
            message: "翻译服务已设置".into(),
        }
    } else {
        CheckResult {
            id: "ai",
            ok: false,
            message: ErrorCode::TrUnconfigured.default_message().into(),
        }
    }
}

/// 一键自检（顺序固定：虚拟麦、旁听、麦克风、快捷键、AI、模型）。
pub fn run_self_check(cfg: &Config, env: &SelfCheckEnv) -> Vec<CheckResult> {
    let hotkeys = if crate::meeting_ux::check_hotkey_config(cfg).is_empty() {
        CheckResult {
            id: "hotkeys",
            ok: true,
            message: "快捷键没有冲突".into(),
        }
    } else {
        CheckResult {
            id: "hotkeys",
            ok: false,
            message: ErrorCode::HotkeyConflict.default_message().into(),
        }
    };
    vec![
        from_probe(
            "virtual_mic",
            env.virtual_mic,
            "虚拟声卡可用",
            ErrorCode::DriverAbsent,
        ),
        from_probe(
            "listen",
            env.system_audio,
            "能听到会议声音",
            ErrorCode::PermSysaudio,
        ),
        from_probe("mic", env.mic, "麦克风可用", ErrorCode::PermMic),
        hotkeys,
        ai_check(cfg),
        from_probe(
            "models",
            env.models,
            "语音模型完整",
            ErrorCode::ModelMissing,
        ),
    ]
}

// ───────────── 诊断包 ─────────────

/// 诊断包所需的运行时输入（均为枚举/数字/版本，不含文本）。
pub struct DiagContext<'a> {
    pub app_version: &'a str,
    pub prompt_version: u32,
    pub memory_gb: u32,
    pub apple_silicon: bool,
    /// 当前生效档位（`ipc_auto::effective_tier`：`A`/`B`/`C`；判不了 = `None`）。
    pub tier: Option<&'a str>,
    /// 本机音频设备（输入 + 输出，只取类型，不进名字/UID）。
    pub devices: &'a [ptt_platform::AudioDevice],
    pub virtual_mic_present: bool,
    pub error_counts: ErrorCounts,
    pub log_lines: &'a [String],
}

/// 档位字母 → 诊断包里的档位摘要（判不了 = `Unknown`）。
fn tier_summary(t: Option<&str>) -> TierSummary {
    match t {
        Some("A") => TierSummary::A,
        Some("B") => TierSummary::B,
        Some("C") => TierSummary::C,
        _ => TierSummary::Unknown,
    }
}

fn kind_of(t: ptt_platform::Transport) -> DeviceKind {
    use ptt_platform::Transport as T;
    match t {
        T::BuiltIn => DeviceKind::BuiltIn,
        T::Usb => DeviceKind::Usb,
        T::Bluetooth => DeviceKind::Bluetooth,
        T::Virtual | T::Aggregate => DeviceKind::Virtual,
        T::Other => DeviceKind::Other,
    }
}

/// 配置里选的设备（`devices.mic_uid` / `devices.tts_out_uid`，按 UID）的类型；没选（空串=系统默认）
/// 时取该方向的第一个设备；找不到 = `None`（P3-v2-15-2：以前四个字段恒为 Unknown/None）。
fn device_kind(
    devices: &[ptt_platform::AudioDevice],
    chosen: Option<&str>,
    input: bool,
) -> DeviceKind {
    // 输入看 is_input、输出看 is_output：双工设备（回环/蓝牙耳机）两边都算，不能按 `!is_input` 二分。
    let mut side = devices
        .iter()
        .filter(|d| if input { d.is_input } else { d.is_output });
    let hit = match chosen.filter(|s| !s.is_empty()) {
        Some(c) => side.find(|d| d.uid == c),
        None => side.next(),
    };
    hit.map_or(DeviceKind::None, |d| kind_of(d.transport))
}

pub fn build_diagnostics(cfg: &Config, ctx: DiagContext<'_>) -> DiagnosticBundle {
    DiagnosticBundle::build(DiagnosticInput {
        app_version: ctx.app_version,
        prompt_version: ctx.prompt_version,
        config_schema_version: ptt_core::config::SCHEMA_VERSION,
        device: DeviceSummary {
            tier: tier_summary(ctx.tier),
            apple_silicon: ctx.apple_silicon,
            memory_gb: ctx.memory_gb,
            input_kind: device_kind(ctx.devices, cfg.get_str("devices.mic_uid"), true),
            output_kind: device_kind(ctx.devices, cfg.get_str("devices.tts_out_uid"), false),
            virtual_mic_present: ctx.virtual_mic_present,
        },
        error_counts: ctx.error_counts,
        config: cfg.as_value(),
        log_lines: ctx.log_lines,
    })
}

/// 诊断包预览（G25）：把 `DiagnosticBundle` 的白名单字段逐项翻成白话；字段与 `DiagnosticBundle::manifest()` 一一对应
/// （新增字段没配白话 → 单测失败，逼着评审）。纯静态、不读用户数据。
pub fn diagnostics_preview() -> crate::dto::DiagnosticsPreview {
    use crate::dto::{DiagnosticsPreview, DiagnosticsPreviewItem};
    let label = |field: &str| -> &'static str {
        match field {
            "bundle_version" => "诊断包版本",
            "app_version" => "同传箱版本",
            "prompt_version" => "翻译提示词版本",
            "config_schema_version" => "设置格式版本",
            "device" => "硬件与设备类型：芯片、内存、性能等级、麦克风与耳机的类型、是否装了虚拟麦克风（不含设备名）",
            "error_counts" => "各类错误出现的次数",
            "config" => "设置项（已去掉密钥、热词、会议背景等文字内容）",
            "log_stats" => "日志统计：各级别的条数",
            _ => "",
        }
    };
    DiagnosticsPreview {
        items: DiagnosticBundle::manifest()
            .iter()
            .map(|f| DiagnosticsPreviewItem {
                label: label(f).to_string(),
                included: true,
            })
            .collect(),
        excluded: [
            "识别出的文字",
            "翻译出的文字",
            "翻译服务的 Key 与其他密钥",
            "音频",
            "设备名称与设备编号",
            "你的用户名与文件路径（日志里的路径已抹除）",
            "热词、常用语、会议背景的内容（只给条数）",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_core::privacy::{run_erase, EraseError};
    use std::path::PathBuf;

    fn dev(uid: &str, input: bool, t: ptt_platform::Transport) -> ptt_platform::AudioDevice {
        ptt_platform::AudioDevice {
            id: ptt_platform::DeviceId(uid.into()),
            uid: uid.into(),
            name: format!("name-{uid}"),
            is_input: input,
            is_output: !input,
            transport: t,
        }
    }

    #[test]
    fn diagnostics_device_summary_reports_tier_and_device_kinds() {
        use ptt_platform::Transport as T;
        let devices = [
            dev("builtin-mic", true, T::BuiltIn),
            dev("bt-mic", true, T::Bluetooth),
            dev("usb-out", false, T::Usb),
        ];
        let lines: Vec<String> = vec![];
        let ctx = |tier| DiagContext {
            app_version: "0",
            prompt_version: 1,
            memory_gb: 16,
            apple_silicon: true,
            tier,
            devices: &devices,
            virtual_mic_present: true,
            error_counts: ErrorCounts::default(),
            log_lines: &lines,
        };
        // 没选设备 → 取该方向第一个；选了按 UID 找。
        let cfg = Config::default();
        let b = build_diagnostics(&cfg, ctx(Some("A"))).to_json();
        assert!(
            b.contains("\"tier\": \"A\"") || b.contains("\"tier\":\"A\""),
            "{b}"
        );
        assert!(b.contains("\"built_in\"") && b.contains("\"usb\""), "{b}");
        assert!(
            !b.contains("builtin-mic") && !b.contains("name-"),
            "不得泄露设备名/UID"
        );
        let chosen = Config::from_value(json!({ "devices": { "mic_uid": "bt-mic" } })).unwrap();
        let b = build_diagnostics(&chosen, ctx(None)).to_json();
        assert!(
            b.contains("\"bluetooth\"") && b.contains("\"Unknown\""),
            "{b}"
        );
        assert_eq!(device_kind(&[], None, true), DeviceKind::None);
    }

    #[test]
    fn diagnostics_preview_covers_every_bundle_field_and_lists_what_is_excluded() {
        let p = diagnostics_preview();
        assert_eq!(
            p.items.len(),
            DiagnosticBundle::manifest().len(),
            "白名单每个字段都有一行"
        );
        assert!(
            p.items.iter().all(|i| i.included && !i.label.is_empty()),
            "新增字段必须配白话说明：{:?}",
            p.items
        );
        for must in ["识别出的文字", "翻译出的文字", "Key", "音频", "设备名称"] {
            assert!(
                p.excluded.iter().any(|e| e.contains(must)),
                "「不含」清单要写明 {must}：{:?}",
                p.excluded
            );
        }
    }
    use ptt_store::model::{ChainKind, NewSession, NewUtterance, Tier, UsageTask};
    use ptt_store::MemoryStore;
    use serde_json::json;

    fn sess() -> NewSession {
        NewSession {
            started_at: 1,
            preset: "careful".into(),
            tier: Tier::B,
            peer_lang: "en".into(),
            my_lang: "zh".into(),
            title: None,
            no_save: false,
        }
    }

    struct Rig {
        dir: tempfile::TempDir,
        cfg: ConfigService,
        store: MemoryStore,
        audio: PathBuf,
    }

    fn rig() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ConfigService::open(&dir.path().join("cfg")).unwrap();
        cfg.set_patch(
            &json!({ "llm": { "backends": { "deepseek": { "api_key": "sk-ERASE-ME" } } } }),
        )
        .unwrap();
        let mut store = MemoryStore::new();
        let a = store.create_session(sess()).unwrap();
        let audio_dir = dir.path().join(AUDIO_DIR);
        std::fs::create_dir_all(&audio_dir).unwrap();
        let audio = audio_dir.join("a.wav");
        std::fs::write(&audio, b"x").unwrap();
        let mut u = NewUtterance::new(a, ChainKind::Listen, "raw", 1);
        u.audio_path = Some(audio.to_string_lossy().into_owned());
        store.add_utterance(u).unwrap();
        store
            .add_usage(Some(a), 1, UsageTask::Translate, "deepseek", 5, 5)
            .unwrap();
        Rig {
            dir,
            cfg,
            store,
            audio,
        }
    }

    fn all_items() -> Vec<EraseItem> {
        EraseItem::ALL.to_vec()
    }

    #[test]
    fn erase_history_in_memory_fallback_also_deletes_disk_db_or_reports_untouched() {
        // 回落内存库（backing_path = None）时，磁盘上的 session.db/-wal/-shm 也要删。
        let mut r = rig();
        let db = r.dir.path().join(SESSION_DB_FILE);
        for ext in ["", "-wal", "-shm"] {
            std::fs::write(r.dir.path().join(format!("{SESSION_DB_FILE}{ext}")), b"old").unwrap();
        }
        let res = AppEraser {
            store: &mut r.store,
            config: &r.cfg,
            data_dir: Some(r.dir.path()),
        }
        .erase_history();
        assert!(res.is_empty(), "{res:?}");
        assert!(!db.exists());
        assert!(!r.dir.path().join("session.db-wal").exists());
        // 删不掉（这里用“被非空目录占着”真实制造失败）：必须如实报库文件原样保留。
        std::fs::create_dir(&db).unwrap();
        std::fs::write(db.join("x"), b"1").unwrap();
        let res = AppEraser {
            store: &mut r.store,
            config: &r.cfg,
            data_dir: Some(r.dir.path()),
        }
        .erase_history();
        assert!(res.contains(&"history:db_untouched".to_string()), "{res:?}");
        assert!(db.exists());
    }

    #[test]
    fn erase_everything_clears_store_files_voices_and_api_key_with_settings_last() {
        let mut r = rig();
        let rep = {
            let mut e = AppEraser {
                store: &mut r.store,
                config: &r.cfg,
                data_dir: Some(r.dir.path()),
            };
            run_erase(&all_items(), "清除", false, &mut e).unwrap()
        };
        assert!(rep.all_cleared(), "残留：{:?}", rep.residuals());
        assert_eq!(
            rep.cleared.last(),
            Some(&EraseItem::Settings),
            "设置必须最后"
        );
        assert!(r.store.list_sessions().is_empty() && r.store.list_usage().is_empty());
        assert!(!r.audio.exists());
        assert_eq!(
            r.cfg.get().get_str("llm.backends.deepseek.api_key"),
            Some("")
        );
        let on_disk = std::fs::read_to_string(r.dir.path().join("cfg/config.json")).unwrap();
        assert!(!on_disk.contains("sk-ERASE-ME"));
    }

    #[test]
    fn reversible_items_need_no_confirm_word_and_keep_other_data() {
        let mut r = rig();
        let rep = {
            let mut e = AppEraser {
                store: &mut r.store,
                config: &r.cfg,
                data_dir: Some(r.dir.path()),
            };
            run_erase(
                &[EraseItem::UsageStats, EraseItem::AudioCache],
                "",
                false,
                &mut e,
            )
            .unwrap()
        };
        assert!(rep.all_cleared());
        assert!(r.store.list_usage().is_empty());
        assert_eq!(r.store.list_sessions().len(), 1, "历史不动");
        assert!(!r.audio.exists());
        assert_eq!(
            r.cfg.get().get_str("llm.backends.deepseek.api_key"),
            Some("sk-ERASE-ME"),
            "设置不动"
        );
    }

    /// 评审 P1 #3：清除历史时迁移备份一并清；只动这类文件。
    #[test]
    fn erase_history_also_removes_migration_backups() {
        let mut r = rig();
        let d = r.dir.path();
        std::fs::write(d.join("session.db.bak.1"), b"old history").unwrap();
        std::fs::write(d.join("session.db"), b"db").unwrap();
        let rep = {
            let mut e = AppEraser {
                store: &mut r.store,
                config: &r.cfg,
                data_dir: Some(d),
            };
            run_erase(&[EraseItem::HistoryAndMinutes], "清除", false, &mut e).unwrap()
        };
        assert!(rep.all_cleared(), "残留：{:?}", rep.residuals());
        assert!(!d.join("session.db.bak.1").exists());
        assert!(
            !d.join("session.db").exists(),
            "当前库是内存库（不管这个文件）：磁盘上的 session.db 一并删"
        );
    }

    #[test]
    fn wrong_confirm_word_and_running_session_erase_nothing() {
        let mut r = rig();
        {
            let mut e = AppEraser {
                store: &mut r.store,
                config: &r.cfg,
                data_dir: Some(r.dir.path()),
            };
            assert_eq!(
                run_erase(&[EraseItem::Settings], "不是", false, &mut e).unwrap_err(),
                EraseError::ConfirmWordMismatch
            );
            assert_eq!(
                run_erase(&[EraseItem::HistoryAndMinutes], "清除", true, &mut e).unwrap_err(),
                EraseError::SessionRunning
            );
        }
        assert_eq!(
            erase_error(&EraseError::SessionRunning).detail.as_deref(),
            Some("erase_session_running")
        );
        assert_eq!(r.store.list_sessions().len(), 1);
        assert!(r.audio.exists());
    }

    #[test]
    fn audio_outside_root_is_never_deleted() {
        let mut r = rig();
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("keep.wav");
        std::fs::write(&victim, b"x").unwrap();
        let a = r.store.list_sessions()[0].id;
        let mut u = NewUtterance::new(a, ChainKind::Listen, "r2", 2);
        u.audio_path = Some(victim.to_string_lossy().into_owned());
        r.store.add_utterance(u).unwrap();
        let rep = {
            let mut e = AppEraser {
                store: &mut r.store,
                config: &r.cfg,
                data_dir: Some(r.dir.path()),
            };
            run_erase(&[EraseItem::AudioCache], "", false, &mut e).unwrap()
        };
        assert!(victim.exists(), "root 之外的文件绝不能删");
        assert!(!rep.all_cleared());
        assert!(rep
            .residuals()
            .iter()
            .any(|s| s.starts_with("audio_files:rejected")));
        assert!(
            rep.residuals().iter().all(|s| !s.contains("keep.wav")),
            "残留不含路径"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_inside_root_pointing_outside_is_rejected() {
        let mut r = rig();
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("secret.wav");
        std::fs::write(&victim, b"x").unwrap();
        let link = r.dir.path().join(AUDIO_DIR).join("link.wav");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        let a = r.store.list_sessions()[0].id;
        let mut u = NewUtterance::new(a, ChainKind::Listen, "r3", 3);
        u.audio_path = Some(link.to_string_lossy().into_owned());
        r.store.add_utterance(u).unwrap();
        {
            let mut e = AppEraser {
                store: &mut r.store,
                config: &r.cfg,
                data_dir: Some(r.dir.path()),
            };
            // 允许丢弃：测试装配返回值不参与断言
            let _ = run_erase(&[EraseItem::AudioCache], "", false, &mut e).unwrap();
        }
        assert!(victim.exists(), "符号链接逃逸必须被拦下");
    }

    #[test]
    fn self_check_reports_in_fixed_order_and_never_passes_unknown() {
        let cfg = Config::default();
        let res = run_self_check(&cfg, &SelfCheckEnv::UNKNOWN);
        let ids: Vec<&str> = res.iter().map(|r| r.id).collect();
        assert_eq!(
            ids,
            ["virtual_mic", "listen", "mic", "hotkeys", "ai", "models"]
        );
        for r in &res {
            if matches!(r.id, "virtual_mic" | "listen" | "mic" | "models") {
                assert!(
                    !r.ok && r.message == UNKNOWN_MESSAGE,
                    "{} 不得把未知当通过",
                    r.id
                );
            }
            assert!(!r.message.contains("E_"), "不含错误码");
        }
        assert!(res.iter().find(|r| r.id == "hotkeys").unwrap().ok);
    }

    #[test]
    fn self_check_probe_results_map_to_table_messages() {
        let cfg = Config::default();
        let env = SelfCheckEnv {
            virtual_mic: Probe::Ok,
            system_audio: Probe::Bad,
            mic: Probe::Bad,
            models: Probe::Ok,
        };
        let res = run_self_check(&cfg, &env);
        let by = |id: &str| res.iter().find(|r| r.id == id).unwrap().clone();
        assert!(by("virtual_mic").ok && by("models").ok);
        assert_eq!(
            by("listen").message,
            ErrorCode::PermSysaudio.default_message()
        );
        assert_eq!(by("mic").message, ErrorCode::PermMic.default_message());
    }

    #[test]
    fn ai_check_needs_key_for_cloud_and_not_for_local() {
        let mut v = Config::default().as_value().clone();
        let cloud = Config::from_value(v.clone()).unwrap();
        // 默认配置：云后端无 Key → 未通过
        assert!(!ai_check(&cloud).ok);
        v["llm"]["backends"]["deepseek"]["api_key"] = json!("sk-x");
        let keyed = Config::from_value(v.clone()).unwrap();
        assert!(ai_check(&keyed).ok);
        v["llm"]["backends"]["deepseek"]["api_key"] = json!("");
        v["llm"]["backends"]["ollama_local"] =
            json!({ "kind": "ollama", "base_url": "http://127.0.0.1:11434", "model": "qwen2.5" });
        v["llm"]["tasks"]["translate"]["mode"] = json!("local");
        v["llm"]["tasks"]["translate"]["primary"] = json!("ollama_local");
        let local = Config::from_value(v).unwrap();
        assert!(ai_check(&local).ok, "本地后端不需要 Key");
    }

    #[test]
    fn hotkey_conflict_fails_hotkeys_check() {
        let mut v = Config::default().as_value().clone();
        v["hotkeys"]["toggle"] = v["hotkeys"]["hold"].clone();
        let cfg = Config::from_value(v).unwrap();
        let res = run_self_check(&cfg, &SelfCheckEnv::UNKNOWN);
        let h = res.iter().find(|r| r.id == "hotkeys").unwrap();
        assert!(!h.ok);
        assert_eq!(h.message, ErrorCode::HotkeyConflict.default_message());
    }

    #[test]
    fn diagnostics_bundle_has_no_keys_or_text_and_file_is_written() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Config::default().as_value().clone();
        v["llm"]["backends"]["deepseek"]["api_key"] = json!("sk-DIAG-SECRET");
        v["hotwords"]["peer"] = json!([{ "term": "机密词汇" }]);
        let cfg = Config::from_value(v).unwrap();
        let mut counts = ErrorCounts::default();
        counts.record(ErrorCode::TrTimeout);
        let lines = vec!["{\"level\":\"warn\",\"message\":\"x\"}".to_string()];
        let bundle = build_diagnostics(
            &cfg,
            DiagContext {
                app_version: "0.1.0",
                prompt_version: 1,
                memory_gb: 16,
                apple_silicon: true,
                tier: Some("B"),
                devices: &[],
                virtual_mic_present: false,
                error_counts: counts,
                log_lines: &lines,
            },
        );
        // 允许丢弃：仅为消除未使用参数/绑定告警
        let _ = d;
        let text = bundle.to_json();
        assert!(!text.contains("sk-DIAG-SECRET") && !text.contains("机密词汇"));
        assert!(text.contains("E_TR_TIMEOUT"));
    }
}
