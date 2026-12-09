//! 组合根（W1）：app 层把配置、会话状态机、会话库、旁听/发言链路句柄装配在一起。
//! 各子模块不含 Tauri 类型（可单测），命令/事件/托盘的薄转发在 `ipc.rs` / `ipc_settings.rs` 与 `lib.rs`。
//!
//! W7 起 [`root::compose`] 是唯一的装配入口（`lib.rs` 与集成测试共用同一条路径）：
//! - `Services::pipeline`：`FanOutPipeline[旁听 actor, 发言 actor, TTS 生命周期, 翻译路由器生命周期]`；
//! - `Services::speak`：发言运行时（`SpeakRuntime`：actor + 热键 + 通知泵 + 快捷短语预翻译），命令层经它投递输入；
//! - `Services::llm` / `Services::tts`：翻译路由器与 TTS 装配（配置热更新、网络事件）；
//! - `Services::store`：会话库（`SqliteStore`，目录不可用时回落内存库）。
//!
//! 状态机权威（FT-72）：旁听链路 = `AppState` 里的 `ptt_core::step`；发言链路 = 发言 actor；`AppState` 持发言链路的镜像。

pub mod asr_hub;
pub mod asr_prep;
pub mod bench_svc;
pub mod cloud;
pub mod config_svc;
pub mod diag_svc;
pub mod glossary_svc;
pub mod history_svc;
pub mod lan_captions_svc;
pub mod link;
pub mod llm;
pub mod mic_wiring;
pub mod minutes_svc;
pub mod mode_wiring;
pub mod model_roots;
pub mod models_svc;
pub mod outbound;
pub mod pass_wiring;
pub mod pipeline;
pub mod plan_svc;
pub mod platform_events;
pub mod privacy_svc;
pub mod process;
pub mod quick_svc;
pub mod root;
pub mod route_log;
pub mod self_rec;
pub mod session;
pub mod session_db;
pub mod speak_wiring;
pub mod startup;
pub mod synth_activity;
pub mod tier_probe;
pub mod translate_probe_svc;
pub mod translator;
pub mod tts_fallback_log;
pub mod tts_wiring;
pub mod ui_state_svc;
pub mod usage;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use ptt_core::diagnostics::ErrorCounts;
use ptt_core::interpreter::Direction;
use ptt_core::session::recovery::HeartbeatTicker;
use ptt_models::roots::ModelRoots;
use ptt_store::{MemoryStore, ReadOnlyReason, Store};

use self::config_svc::ConfigService;
use self::pipeline::{NoopPipeline, PipelineHandle};
use self::translator::SwappableTranslator;
use crate::listen::ports::PeerBus;
use crate::speak::gate::{EchoGate, GateCfg};

/// 会话库（`Mutex` 内是 trait 对象，便于日后替换后端）。
pub type SharedStore = Mutex<Box<dyn Store + Send>>;

/// 云端同传降级态（票 06）：按方向分槽。托盘/菜单栏只读 `any()`——一个方向恢复（或停止）
/// 不得清掉另一个方向仍在降级的标记。
#[derive(Debug, Default)]
pub struct CloudDegraded {
    listen: AtomicBool,
    speak: AtomicBool,
}

impl CloudDegraded {
    pub fn store(&self, direction: Direction, broken: bool) {
        let slot = match direction {
            Direction::Listen => &self.listen,
            Direction::Speak => &self.speak,
        };
        slot.store(broken, Ordering::SeqCst);
    }

    pub fn any(&self) -> bool {
        self.listen.load(Ordering::SeqCst) || self.speak.load(Ordering::SeqCst)
    }
}

/// app 层持有的全部服务。字段公开：命令层与测试直接取用。
pub struct Services {
    pub config: ConfigService,
    pub store: Arc<SharedStore>,
    /// 会话库启动期只读原因（版本更高 / 迁移失败）；装配时由 `lib.rs` 从 `OpenedSessionStore.read_only` 写入，
    /// 供 `tray_state.read_only` 与写入被拒的解释（`migration-truth/03`）。`None` = 可写。
    pub db_read_only: Option<ReadOnlyReason>,
    pub pipeline: Arc<dyn PipelineHandle>,
    /// 翻译句柄（旁听/发言 actor 共用）；翻译 router 就绪后 `translator.set(..)` 换入，默认“未配置”。
    pub translator: Arc<SwappableTranslator>,
    /// 旁听方向云端腿槽（装配后 `set` 一次；票 06「重试云端」经 `quick_run` 读它，未装配视为无）。
    /// 票 10：槽可热重建，命令层始终读当前腿。
    pub cloud: OnceLock<Arc<cloud::CloudLegSlot>>,
    /// 发言方向云端腿槽（票 79）：`cmd.link.retry.speak` 与降级行的「重试」用；未装配视为无。
    pub cloud_speak: OnceLock<Arc<cloud::CloudLegSlot>>,
    /// 回声门控：发言链路播放期间把系统声音/麦克风样本置零；旁听 actor 在 VAD 前过它。两条链路必须用同一实例。
    pub echo_gate: Arc<EchoGate>,
    /// 旁听 → 发言侧信号通道（对方文本/语音时长）；发言 actor 装配时 `bind_text`/`bind_speech`。
    pub peer: Arc<PeerBus>,
    /// 应用数据目录（音频缓存、音色包、诊断包、pid 文件所在）；取不到时为 None（相关操作降级为空操作）。
    pub data_dir: Option<PathBuf>,
    /// 日志目录（诊断包读最近日志行）。
    pub log_dir: Option<PathBuf>,
    /// 当前会话库 id（0 = 无会话），与 `StoreUsageSink` 共享。
    pub session_marker: Arc<AtomicU64>,
    /// 刚被全停/结束的会话 id（0 = 无）：全停、结束记录会先清 `session_marker`，而排队句的落库在发言 actor 里异步进行，
    /// 落库时按它归属（N-1317）。只在 `drain` 标记的落库通知里读取。
    pub drain_session: Arc<AtomicU64>,
    /// 演练模式（向导 `rehearsal_set`）：发言链路的唯一出声点 `GatedOutput` 持有同一个 `Arc`，开启后虚拟麦只驱动电平条、不写样本。
    pub rehearsal: Arc<AtomicBool>,
    /// 云端同传降级态（票 06，按方向分槽）：菜单栏/托盘据此显示「有问题」；由云腿装配层写，只读消费。
    pub cloud_degraded: Arc<CloudDegraded>,
    /// 自听监听（`speak.self_monitor`，N-1166）：`GatedOutput` 每块读它；desired = 配置，allowed = 设备守卫（实际输出是耳机类）。
    pub self_monitor: Arc<crate::speak::outputs::SelfMonitorStatus>,
    /// 错误码计数（诊断包用）。
    pub error_counts: Mutex<ErrorCounts>,
    pub heartbeat: Mutex<HeartbeatTicker>,
    /// 发言运行时（装配后 `set` 一次；未启动成功时为空，命令层返回“发言未就绪”）。
    pub speak: OnceLock<Arc<crate::speak::runtime::SpeakRuntime>>,
    /// 平台事件泵（装配后 `set` 一次；`set_config` 的自听设备守卫读它，N-1166）。
    pub pump: OnceLock<Arc<platform_events::PlatformPump>>,
    /// 原声直通控制器（组合根装配后 `set` 一次；`passthrough_state_get` 读它，spec/audio-pipeline §14）。
    pub passthrough: OnceLock<Arc<crate::speak::passthrough::PassController>>,
    /// 电平计（组合根装配后 `set` 一次；`levels_watch` 与窗口销毁钩子读它，V2 G09/G49）。
    pub levels: OnceLock<Arc<crate::speak::passthrough::LevelMeter>>,
    /// 虚拟麦写端健康指标读取（G53；组合根装配后 `set` 一次；`selftest`/`preflight_loopback` 被动口径读它，不写设备）。
    pub vmic_stats: OnceLock<Arc<dyn Fn() -> crate::speak::vmic::VmicStats + Send + Sync>>,
    /// 自测服务（V2-8a-1，G22；组合根装配后 `set` 一次）。
    pub selftest: OnceLock<Arc<crate::selftest::service::SelfTestService>>,
    /// 自测自动触发调度（V2-8c，G27；组合根装配后 `set` 一次）：设备变化/唤醒/恢复/错误/会议软件探针都经它上报。
    pub auto_selftest: OnceLock<Arc<crate::selftest::trigger::AutoTrigger>>,
    /// 翻译路由器装配（配置热更新/网络事件/纪要适配）。
    pub llm: OnceLock<Arc<llm::LlmHub>>,
    /// 发言链路的唯一出声点（`GatedOutput`，组合根装配后 `set` 一次）：`rehearsal_set(true)` 时据此清虚拟麦缓冲。
    pub output: OnceLock<Arc<dyn crate::speak::ports::VirtualMicSink>>,
    /// TTS 装配（引擎降级链、`voice.*` 热更新）。
    pub tts: OnceLock<Arc<tts_wiring::TtsHub>>,
    /// 旁听句补读（`tts_replay` 在发言缓存里找不到该句时转到这里，T-0056）；组合根装配后 `set` 一次，未装配时视为无。
    pub listen_replay: OnceLock<Arc<dyn crate::listen::ports::ListenReplay>>,
    /// 离线回放（票 #135）：组合根用真实识别/翻译工厂装配一次；未装配（内存装配/降级）时命令返回 `unavailable:replay`。
    pub replay: OnceLock<Arc<crate::replay::ReplayHub>>,
    /// 说话人账本（票 26）：`speakers_known` 读已确认的名字、`speakers_rename` 把改名同步回内存；
    /// 与旁听 actor 用的是同一个 `DiarTagger`，由 `lib.rs` 在装配前 `set` 一次；未装配（测试/降级）时视为空。
    pub tagger: OnceLock<Arc<dyn crate::listen::ports::SpeakerTagger>>,
    /// 平台热键服务（组合根装配后 `set` 一次）：设置保存前的热键试注册（`meeting_ux::preflight_hotkeys`）与
    /// 热键显示串（`HotkeyService::format_hotkey_display`）；未装配（测试/降级）时相关逻辑退化为只做规格检查/中性显示。
    pub hotkey: OnceLock<Arc<dyn ptt_platform::HotkeyService>>,
    /// 全局热键暂停门（`hotkeys_suspend` / `hotkey_test` 用；与 `hotkey` 是同一个服务的包装，波 4b-E）。
    pub hotkey_gate: OnceLock<Arc<crate::quick_hotkeys::GatedHotkeys>>,
    /// 平台权限管理（组合根装配后 `set` 一次）：向导的 `perms_check` / `perms_open_settings` 经它读状态、打开系统设置面板；
    /// 未装配（测试/降级）时 `perms_check` 返回 `not_applicable`。
    pub perms: OnceLock<Arc<dyn ptt_platform::PermissionManager>>,
    /// 平台虚拟麦克风探测（组合根装配后 `set` 一次）：发言前置门（票 16）在切换“一直说”前判它一次；
    /// 未装配（测试/降级）时视为已安装，不误拦。
    pub vmic: OnceLock<Arc<dyn ptt_platform::VirtualMicProvider>>,
    /// 系统翻译平台入口（组合根装配后 `set` 一次）：`system_mt_status` / `system_mt_prepare` 与翻译兜底读它；
    /// 未装配（极少数测试）时命令退回 `platform::services()`。
    pub system_mt: OnceLock<Arc<dyn ptt_platform::SystemMt>>,
    /// 快捷操作：撤销日志、`state.json.quick_mru`、窗口宿主、旁听健康（T-0048）。
    pub quick: quick_svc::QuickService,
    /// 说话人回填操作日志（`backfill_undo{op_id}` 按它回退，T-0058）。
    pub backfill: history_svc::BackfillLog,
    /// 历史译文编辑的撤销日志（`history_undo{op_id}` 按它回退，ADR-0021，票 12）。
    pub history_edits: history_svc::HistoryEditLog,
    /// 纪要运行时（组合根装配后 `set` 一次；`minutes_*` 命令读状态、手动刷新，T-0058）。
    pub minutes: OnceLock<Arc<minutes_svc::MinutesHub>>,
    /// 纪要术语板（票 18）：纪要运行时写、旁听 actor 读；同一实例，按 `session_id` 隔离。
    pub terms: Arc<crate::listen::terms::TermsBoard>,
    /// 模型根（组合根构造一次并注入；供给、自测、设备状态、preflight、横幅、bench、卸载共用这一份）。
    pub model_roots: ModelRoots,
    /// 本次启动检测到的包型变化（一次性说明用；不落盘）。
    pack_change: Mutex<Option<ptt_models::roots::PackChange>>,
    /// C4 换包说明本次启动是否已经实际展示过（只存内存；展示一次后不再重复）。
    pack_notice_shown: AtomicBool,
    /// 模型供给（备齐必需模型、可选模型按需下载、随包复制；`models_*` 命令与向导共用，波 5 P1）。
    pub models: Arc<models_svc::ModelSupply>,
    /// 界面记忆状态（`state.json.ui`，`ui_state_get/set`，V2-1A G05；不进 config、不进导出）。
    pub ui_state: ui_state_svc::UiStateService,
    /// 真实基准（`state.json benchmark`/`tier` 读写、取消/并发闸；只有 `bench_run` 命令会真跑，V2-8b G24）。
    pub bench: bench_svc::BenchService,
    /// 翻译接口首 token 实测（本进程最近一次成功测试；`capability_report` 的“翻译接口响应”读它，N-1119）。
    pub translate_probe: translate_probe_svc::TranslateProbe,
    /// 同网络看字幕（局域网字幕页，ADR-0022；票 07）：本地 HTTP 骨架与生命周期。
    pub lan_captions: lan_captions_svc::LanCaptionsService,
}

impl Services {
    /// 全内存装配（测试与目录不可用时的降级）。
    pub fn in_memory() -> Self {
        Self::new(
            ConfigService::memory(),
            Box::new(MemoryStore::new()),
            None,
            None,
        )
    }

    pub fn new(
        config: ConfigService,
        store: Box<dyn Store + Send>,
        data_dir: Option<PathBuf>,
        log_dir: Option<PathBuf>,
    ) -> Self {
        let roots = model_roots::for_app(data_dir.as_deref(), None);
        Self::with_model_roots(roots, config, store, data_dir, log_dir)
    }

    /// 用组合根已构造好的模型根装配（测试也用它注入固定根）。
    pub fn with_model_roots(
        model_roots: ModelRoots,
        config: ConfigService,
        store: Box<dyn Store + Send>,
        data_dir: Option<PathBuf>,
        log_dir: Option<PathBuf>,
    ) -> Self {
        let quick = quick_svc::QuickService::new(data_dir.as_ref().map(|d| d.join("state.json")));
        let ui_state =
            ui_state_svc::UiStateService::open(data_dir.as_ref().map(|d| d.join("state.json")));
        let bench = bench_svc::BenchService::open(data_dir.as_ref().map(|d| d.join("state.json")));
        let models = Arc::new(models_svc::for_roots(&model_roots));
        // 启动修复：丢弃悬空槽/偏好、回落到包默认计划；只读配置跳过写（spec §6.5 / §6.6）。
        if let Err(e) = plan_svc::repair_and_persist(&config, models.manifest(), model_roots.pack) {
            tracing::warn!(target: "ptt::app", err = %e, "plan repair failed");
        }
        let self_monitor_desired = config.get().get_bool("speak.self_monitor").unwrap_or(true);
        Self {
            config,
            store: Arc::new(Mutex::new(store)),
            db_read_only: None,
            pipeline: Arc::new(NoopPipeline),
            translator: Arc::new(SwappableTranslator::default()),
            cloud: OnceLock::new(),
            cloud_speak: OnceLock::new(),
            echo_gate: Arc::new(EchoGate::new(GateCfg::default())),
            peer: Arc::new(PeerBus::default()),
            data_dir,
            log_dir,
            session_marker: Arc::new(AtomicU64::new(0)),
            drain_session: Arc::new(AtomicU64::new(0)),
            rehearsal: Arc::new(AtomicBool::new(false)),
            cloud_degraded: Arc::new(CloudDegraded::default()),
            self_monitor: Arc::new(crate::speak::outputs::SelfMonitorStatus::new(
                self_monitor_desired,
            )),
            error_counts: Mutex::new(ErrorCounts::default()),
            heartbeat: Mutex::new(HeartbeatTicker::new()),
            speak: OnceLock::new(),
            pump: OnceLock::new(),
            passthrough: OnceLock::new(),
            levels: OnceLock::new(),
            vmic_stats: OnceLock::new(),
            selftest: OnceLock::new(),
            auto_selftest: OnceLock::new(),
            llm: OnceLock::new(),
            output: OnceLock::new(),
            tts: OnceLock::new(),
            listen_replay: OnceLock::new(),
            replay: OnceLock::new(),
            tagger: OnceLock::new(),
            hotkey: OnceLock::new(),
            hotkey_gate: OnceLock::new(),
            perms: OnceLock::new(),
            vmic: OnceLock::new(),
            system_mt: OnceLock::new(),
            quick,
            backfill: history_svc::BackfillLog,
            history_edits: history_svc::HistoryEditLog::default(),
            minutes: OnceLock::new(),
            terms: Arc::new(crate::listen::terms::TermsBoard::default()),
            model_roots,
            pack_change: Mutex::new(None),
            pack_notice_shown: AtomicBool::new(false),
            models,
            ui_state,
            bench,
            translate_probe: translate_probe_svc::TranslateProbe::default(),
            lan_captions: lan_captions_svc::LanCaptionsService::new(),
        }
    }

    /// 注入实际链路句柄。
    pub fn with_pipeline(mut self, p: Arc<dyn PipelineHandle>) -> Self {
        self.pipeline = p;
        self
    }

    /// 本次查询唯一使用的模型目录（`dev_override` 优先；见 [`ModelRoots::resolve`]）。
    pub fn model_root(&self) -> &Path {
        self.model_roots.resolve()
    }

    /// 记录本次启动的包型变化（仅内存，不落新键）。
    pub fn set_pack_change(&self, change: ptt_models::roots::PackChange) {
        *self
            .pack_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(change);
    }

    /// 标记 C4 换包说明已展示；返回 true = 本次是第一次（可以展示）。
    pub fn mark_pack_notice_shown(&self) -> bool {
        !self.pack_notice_shown.swap(true, Ordering::SeqCst)
    }

    /// 本次启动检测到的包型变化；没有换包时为 `None`。
    pub fn pack_change(&self) -> Option<ptt_models::roots::PackChange> {
        *self
            .pack_change
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_change_is_remembered_for_the_boot_only() {
        let svc = Services::in_memory();
        assert_eq!(svc.pack_change(), None);
        svc.set_pack_change(ptt_models::roots::PackChange::Downgraded);
        assert_eq!(
            svc.pack_change(),
            Some(ptt_models::roots::PackChange::Downgraded)
        );
        svc.set_pack_change(ptt_models::roots::PackChange::Upgraded);
        assert_eq!(
            svc.pack_change(),
            Some(ptt_models::roots::PackChange::Upgraded)
        );
    }

    /// 注入的模型根同时驱动 `model_root()` 与供给安装目录，不再各自解析。
    #[test]
    fn injected_model_roots_drive_accessor_and_supply() {
        let dir = tempfile::tempdir().unwrap();
        let svc = Services::with_model_roots(
            ModelRoots::new(dir.path()),
            ConfigService::memory(),
            Box::new(MemoryStore::new()),
            None,
            None,
        );
        assert_eq!(svc.model_root(), dir.path());
        assert_eq!(svc.models.install_dir(), dir.path());
    }

    /// `dev_override` 置位时只查覆盖目录（用户根存在也不回退）。
    #[test]
    fn dev_override_is_the_only_root_for_accessor_and_supply() {
        let user = tempfile::tempdir().unwrap();
        let dev = tempfile::tempdir().unwrap();
        let roots = ModelRoots {
            user_root: user.path().to_path_buf(),
            bundled_root: None,
            pack: ptt_models::roots::Pack::Minimal,
            dev_override: Some(dev.path().to_path_buf()),
        };
        let svc = Services::with_model_roots(
            roots,
            ConfigService::memory(),
            Box::new(MemoryStore::new()),
            None,
            None,
        );
        assert_eq!(svc.model_root(), dev.path());
        assert_eq!(svc.models.install_dir(), dev.path());
    }

    #[test]
    fn cloud_degraded_is_per_direction_and_recovers_independently() {
        // 票 06：旁听恢复不得清掉发言仍在降级的托盘标记（反例：改回单个 AtomicBool → 本测试变红）。
        let flags = CloudDegraded::default();
        assert!(!flags.any());
        flags.store(Direction::Listen, true);
        assert!(flags.any());
        flags.store(Direction::Speak, true);
        assert!(flags.any());
        flags.store(Direction::Listen, false);
        assert!(flags.any(), "旁听恢复后发言仍在降级");
        flags.store(Direction::Speak, false);
        assert!(!flags.any());
    }

    /// 启动修复接线：组合根构造 `Services` 时必须丢弃悬空 `models.slots` 并写回配置（spec §6.5）。
    /// 删掉 `with_model_roots` 里的 `repair_and_persist` 调用后本测试变红（槽仍指向不存在的模型）。
    #[test]
    fn startup_repairs_dangling_model_slot_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.json"),
            serde_json::json!({
                "schema_version": 6,
                "models": {
                    "plan": "custom",
                    "slots": {"vad": "vad", "asr": "gone"}
                }
            })
            .to_string(),
        )
        .unwrap();
        let config = ConfigService::open(dir.path()).unwrap();
        let roots = ModelRoots {
            user_root: dir.path().to_path_buf(),
            bundled_root: None,
            pack: ptt_models::roots::Pack::Minimal,
            dev_override: None,
        };
        let svc =
            Services::with_model_roots(roots, config, Box::new(MemoryStore::new()), None, None);
        let models = svc.config.get().get("models").cloned().expect("models 段");
        assert_eq!(
            models["plan"], "minimal",
            "悬空槽使 custom 缺核心 → 回落到包默认"
        );
        assert_eq!(models["slots"], serde_json::json!({}), "悬空槽必须移除");

        // 重新打开：修复结果已落盘，不是只在内存里。
        let reopened = ConfigService::open(dir.path()).unwrap();
        let stored = reopened.get().get("models").cloned().expect("models 段");
        assert_eq!(stored["plan"], "minimal", "修复结果必须持久化");
        assert_eq!(stored["slots"], serde_json::json!({}));
    }

    /// 入口刷新：损坏包不是合法的 `ui.pack_notice` 值，必须保留旧通知，也不产生一次性换包说明。
    #[test]
    fn startup_broken_pack_keeps_pack_notice_and_reports_no_change() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.json"),
            serde_json::json!({
                "schema_version": 6,
                "ui": {"pack_notice": "recommended"}
            })
            .to_string(),
        )
        .unwrap();
        let config = ConfigService::open(dir.path()).unwrap();
        let roots = ModelRoots {
            user_root: dir.path().to_path_buf(),
            bundled_root: None,
            pack: ptt_models::roots::Pack::Broken,
            dev_override: None,
        };
        let svc =
            Services::with_model_roots(roots, config, Box::new(MemoryStore::new()), None, None);
        crate::refresh_entry_core(&svc);
        assert_eq!(
            svc.config.get().get_str("ui.pack_notice"),
            Some("recommended"),
            "损坏包不得覆写旧通知"
        );
        assert_eq!(svc.pack_change(), None, "损坏包不产生一次性换包说明");
    }

    /// 引导未完成时换包方向只捕获、不推进 `ui.pack_notice`；引导完成后才写并供 C4 展示。
    #[test]
    fn guided_false_keeps_pack_notice_until_the_guide_is_finished() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.json"),
            serde_json::json!({
                "schema_version": 6,
                "onboarding": {"guided": false},
                "ui": {"pack_notice": "recommended"}
            })
            .to_string(),
        )
        .unwrap();
        let config = ConfigService::open(dir.path()).unwrap();
        let roots = ModelRoots {
            user_root: dir.path().to_path_buf(),
            bundled_root: None,
            pack: ptt_models::roots::Pack::Minimal,
            dev_override: None,
        };
        let svc =
            Services::with_model_roots(roots, config, Box::new(MemoryStore::new()), None, None);

        crate::refresh_entry_core(&svc);
        assert_eq!(
            svc.config.get().get_str("ui.pack_notice"),
            Some("recommended"),
            "guided=false 时保留旧通知，等引导完成能展示 C4 后再推进"
        );
        assert_eq!(
            svc.pack_change(),
            Some(ptt_models::roots::PackChange::Downgraded),
            "换包方向仍要捕获，供引导完成后的一次性说明"
        );

        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"guided": true}}))
            .unwrap();
        crate::refresh_entry_core(&svc);
        assert_eq!(
            svc.config.get().get_str("ui.pack_notice"),
            Some("minimal"),
            "引导完成后才把通知推进到当前包型"
        );
    }
}
