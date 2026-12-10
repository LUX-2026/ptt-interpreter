//! 快捷操作服务（T-0048b）：撤销日志、`state.json.quick_mru`（最近使用，防抖写入）、窗口宿主、旁听健康、外部横幅。
//!
//! 纯 app 层状态，不含 Tauri 类型：窗口相关能力经 [`QuickHost`] 注入（生产 = Tauri 实现，测试 = fake）。
//! 时间经 [`NowFn`] 注入，便于测试撤销 10 秒与 MRU 防抖。

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use ptt_core::scene::{Mru, UndoLog};
use serde_json::{json, Value};

use crate::quick::{
    Banner, BannerKind, ListenHealth, ListenSourceActual, ListenStatusSnap, RoomLegSnap,
    SystemAudioPermission,
};

/// 窗口宿主：快捷操作里“要动窗口”的那几项（字幕显示/隐藏）。
pub trait QuickHost: Send + Sync {
    fn overlay_visible(&self) -> bool;
    fn toggle_overlay(&self) -> Result<(), String>;
    /// 显示字幕窗（幂等：已显示则不动；`cmd.overlay.show`）。默认由 `toggle_overlay` 推出，替身无需实现。
    fn show_overlay(&self) -> Result<(), String> {
        if self.overlay_visible() {
            Ok(())
        } else {
            self.toggle_overlay()
        }
    }
    /// 隐藏字幕窗（幂等：已隐藏则不动；`cmd.overlay.hide`）。
    fn hide_overlay(&self) -> Result<(), String> {
        if self.overlay_visible() {
            self.toggle_overlay()
        } else {
            Ok(())
        }
    }
    /// 把键盘给字幕窗手柄条/控制簇（`cmd.overlay.focus`，F6：VoiceOver/键盘用户入口）。默认不支持。
    fn focus_overlay(&self) -> Result<(), String> {
        Err("focus unsupported".into())
    }
    /// 显示字幕窗（`hotkeys.unlock_overlay`；2026-11-25 移除点击穿透后即“打开/显示”，W-01）。
    fn unlock_overlay(&self) -> Result<(), String>;
    /// 把字幕窗放回默认位置（`cmd.overlay.reset_pos`，N-282）：显示字幕窗并通知它自己复位。默认不支持（测试替身/未装配）。
    fn reset_overlay_pos(&self) -> Result<(), String> {
        Err("reset_pos unsupported".into())
    }
}

/// 毫秒时钟（Unix 墙钟；撤销与 MRU 共用）。
pub type NowFn = Arc<dyn Fn() -> u64 + Send + Sync>;

pub fn system_now() -> NowFn {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| u64::try_from(d.as_millis()).ok())
            .unwrap_or(0)
    })
}

/// `quick_mru` 写盘的最小间隔（防抖）：期间的更多使用只记内存，间隔到了的下一次使用/会话结束/退出时写。
pub const MRU_FLUSH_GAP_MS: u64 = 2_000;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `state.json` 里的 `quick_mru`：内存为准，防抖写回；写回时只改这一个键，其余键原样保留。
struct MruFile {
    mru: Mru,
    path: Option<PathBuf>,
    last_flush_ms: Option<u64>,
    dirty: bool,
}

impl MruFile {
    fn open(path: Option<PathBuf>) -> Self {
        let mru = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .map(|v| Mru::from_state(&v))
            .unwrap_or_default();
        Self {
            mru,
            path,
            last_flush_ms: None,
            dirty: false,
        }
    }

    fn touch(&mut self, id: &str, now_ms: u64) {
        self.mru.touch(id, now_ms);
        self.dirty = true;
        if self
            .last_flush_ms
            .is_none_or(|t| now_ms.saturating_sub(t) >= MRU_FLUSH_GAP_MS)
        {
            self.flush(now_ms);
        }
    }

    fn flush(&mut self, now_ms: u64) {
        if !self.dirty {
            return;
        }
        // 失败也记下时间：别在磁盘有问题时每次使用都重试（下次会话结束/退出再试）。
        self.last_flush_ms = Some(now_ms);
        let Some(path) = &self.path else {
            self.dirty = false;
            return;
        };
        // 与 `ui_state_svc` 共用锁：同一个 state.json 的读-改-写不互相丢更新。
        let _guard = super::ui_state_svc::STATE_FILE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut state = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        self.mru.write_into(&mut state);
        let text = serde_json::to_string_pretty(&state).unwrap_or_default();
        match ptt_platform::fs_perm::write_atomic_private(path, text.as_bytes()) {
            Ok(()) => self.dirty = false,
            Err(e) => {
                tracing::warn!(target: "ptt::app", err = %e, "quick_mru write failed");
            }
        }
    }
}

type ChangeHook = Arc<dyn Fn() + Send + Sync>;
type SharingSink = Arc<dyn Fn(bool) + Send + Sync>;
/// 旁听健康变化钩子。
type HealthHook = Arc<dyn Fn(ListenHealth) + Send + Sync>;

/// 快捷操作的 app 层状态。
pub struct QuickService {
    undo: Mutex<UndoLog>,
    mru: Mutex<MruFile>,
    host: RwLock<Option<Arc<dyn QuickHost>>>,
    health: Mutex<ListenHealth>,
    /// 旁听侧翻译健康（连续最终失败句数 + 是否已降级）；事实由 listen actor 计数，这里只存快照。
    translate: Mutex<(u32, bool)>,
    /// `both` 听源下房间影子腿的运行时状态（N-1293）；事实由 listen actor 写，这里只存快照。
    room_leg: Mutex<Option<RoomLegSnap>>,
    /// 听状态快照（#153）：权限 / 来源腿 / 帧事实；事实由 listen actor 写，这里只存快照。
    listen_status: Mutex<Option<ListenStatusSnap>>,
    /// 权限缺失/麦克风兜底的横幅（#153）：与 `banner`（引导）分槽，合并进同一个 `TrayState.banner`。
    listen_perm_banner: Mutex<Option<Banner>>,
    banner: Mutex<Option<Banner>>,
    /// “本次不保存历史”（`BannerKind::Storage`）：与 `banner`（权限/模型/虚拟麦）分槽，互不覆盖；合并规则见 [`Self::banner`]。
    storage_banner: Mutex<Option<Banner>>,
    on_change: RwLock<Option<ChangeHook>>,
    sharing_sink: RwLock<Option<SharingSink>>,
    now: NowFn,
    /// 旁听健康变化钩子（V2-8c：自测自动触发的"没字幕"类错误源）。
    health_hook: RwLock<Option<HealthHook>>,
    /// 上一次对外发出的（当前场景 id，已改动），用于 `scene_changed` 判变化。
    last_scene: Mutex<Option<(Option<String>, bool)>>,
    /// 系统睡眠唤醒后设备恢复中（N-280：胶囊 `waking`；由平台泵置位/清除）。
    waking: std::sync::atomic::AtomicBool,
    /// 最近一次“发言送出成功”的墙钟毫秒（N-281：托盘图标 `Badge::Done` 约 2 秒）。
    sent_at: Mutex<Option<u64>>,
}

/// “刚送出”角标的持续时间（毫秒）。
pub const SENT_BADGE_MS: u64 = 2_000;

/// #153：权限缺失/麦克风兜底 → 同一条 `BannerKind::Perm` 横幅（首句与 HUD/S2 同句）。
/// `room`（`not_applicable`）永不出现；权限恢复即 `None`。
fn listen_permission_banner(snap: &ListenStatusSnap) -> Option<Banner> {
    let permission = snap.permission.system_audio;
    let missing = matches!(
        permission,
        SystemAudioPermission::Denied
            | SystemAudioPermission::NotDetermined
            | SystemAudioPermission::Unknown
    );
    if !missing {
        return None;
    }
    let key = if snap.source == ListenSourceActual::Microphone {
        "overlay.restricted.mic_fallback"
    } else {
        "overlay.restricted.fact"
    };
    Some(Banner {
        kind: BannerKind::Perm,
        text: crate::tray::text(key),
        action: crate::quick::BannerAction {
            label: crate::tray::text("overlay.restricted.action"),
            cmd: "cmd.window.permissions".into(),
        },
    })
}

impl QuickService {
    /// `state_path` = `state.json` 路径（取不到数据目录时为 None：只记内存）。
    pub fn new(state_path: Option<PathBuf>) -> Self {
        Self {
            undo: Mutex::new(UndoLog::new()),
            mru: Mutex::new(MruFile::open(state_path)),
            host: RwLock::new(None),
            health: Mutex::new(ListenHealth::Ok),
            translate: Mutex::new((0, false)),
            room_leg: Mutex::new(None),
            listen_status: Mutex::new(None),
            listen_perm_banner: Mutex::new(None),
            banner: Mutex::new(None),
            storage_banner: Mutex::new(None),
            on_change: RwLock::new(None),
            sharing_sink: RwLock::new(None),
            health_hook: RwLock::new(None),
            now: system_now(),
            last_scene: Mutex::new(None),
            waking: std::sync::atomic::AtomicBool::new(false),
            sent_at: Mutex::new(None),
        }
    }

    /// 设置“唤醒后设备恢复中”；变化才通知聚合状态（返回是否变化）。
    pub fn set_waking(&self, on: bool) -> bool {
        let changed = self.waking.swap(on, std::sync::atomic::Ordering::SeqCst) != on;
        if changed {
            self.notify_changed();
        }
        changed
    }

    pub fn waking(&self) -> bool {
        self.waking.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 记一次“发言送出成功”（边沿）：托盘图标短暂带对勾，到期自动再通知一次让它消失（N-281）。
    pub fn mark_sent(&self) {
        *lock(&self.sent_at) = Some((self.now)());
        self.notify_changed();
        let f = self
            .on_change
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(f) = f {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(SENT_BADGE_MS + 50));
                f();
            });
        }
    }

    /// 是否仍在“刚送出”的角标期内。
    pub fn just_sent(&self) -> bool {
        lock(&self.sent_at).is_some_and(|t| (self.now)().saturating_sub(t) < SENT_BADGE_MS)
    }

    /// 换时钟（测试）。
    pub fn with_clock(mut self, now: NowFn) -> Self {
        self.now = now;
        self
    }

    pub fn now_ms(&self) -> u64 {
        (self.now)()
    }

    pub fn set_host(&self, h: Arc<dyn QuickHost>) {
        *self.host.write().unwrap_or_else(PoisonError::into_inner) = Some(h);
    }

    pub fn host(&self) -> Option<Arc<dyn QuickHost>> {
        self.host
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn health(&self) -> ListenHealth {
        *lock(&self.health)
    }

    /// 旁听 actor（T-0050A）上报健康分类；返回是否变化（变化时触发 `tray_state` 发布）。
    pub fn set_health(&self, h: ListenHealth) -> bool {
        let changed = {
            let mut g = lock(&self.health);
            let changed = *g != h;
            *g = h;
            changed
        };
        if changed {
            let hook = self
                .health_hook
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(f) = hook {
                f(h);
            }
            self.notify_changed();
        }
        changed
    }

    /// 绑定旁听健康变化钩子（变化时调用，参数为新分类；钩子里不得阻塞）。
    /// 记旁听侧翻译健康（`tr_fail_streak` + `translate_broken`）；变化才通知聚合状态。
    pub fn set_translate_health(&self, streak: u32, broken: bool) -> bool {
        let changed = {
            let mut g = lock(&self.translate);
            let changed = *g != (streak, broken);
            *g = (streak, broken);
            changed
        };
        if changed {
            self.notify_changed();
        }
        changed
    }

    pub fn translate_health(&self) -> (u32, bool) {
        *lock(&self.translate)
    }

    /// 旁听 actor 上报 `both` 房间腿运行时状态（N-1293）；变化才通知聚合状态（`tray_state` 重发）。
    pub fn set_room_leg(&self, snap: Option<RoomLegSnap>) -> bool {
        let changed = {
            let mut g = lock(&self.room_leg);
            let changed = *g != snap;
            *g = snap;
            changed
        };
        if changed {
            self.notify_changed();
        }
        changed
    }

    pub fn room_leg(&self) -> Option<RoomLegSnap> {
        (*lock(&self.room_leg)).clone()
    }

    /// 旁听 actor 上报听状态快照（#153）：写 `tray_state.permission/source/stream`，
    /// 同时只在权限缺失/麦克风兜底时挂同一条 `BannerKind::Perm` 横幅（恢复/没在听即撤下）。
    /// `None` = 当前没在听：快照与权限横幅一起清空，前端回落旧行为。
    /// `CaptureFailed` 是“采集死掉”，由既有失败横幅承载，不得同时出现「去授权」。
    /// 变化才通知聚合状态（≤2Hz，随 actor tick）。
    pub fn set_listen_status(&self, snap: Option<ListenStatusSnap>) -> bool {
        let health = *lock(&self.health);
        let banner = match &snap {
            Some(s) if !matches!(health, ListenHealth::CaptureFailed) => {
                listen_permission_banner(s)
            }
            _ => None,
        };
        let changed = {
            let mut g = lock(&self.listen_status);
            let changed = *g != snap;
            *g = snap;
            changed
        };
        let banner_changed = {
            let mut g = lock(&self.listen_perm_banner);
            let changed = *g != banner;
            *g = banner;
            changed
        };
        if changed || banner_changed {
            self.notify_changed();
        }
        changed || banner_changed
    }

    pub fn listen_status(&self) -> Option<ListenStatusSnap> {
        (*lock(&self.listen_status)).clone()
    }

    pub fn set_health_hook(&self, f: HealthHook) {
        *self
            .health_hook
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(f);
    }

    /// 外部横幅（权限/虚拟麦/模型类，来源在后续卡接入）：优先于由配置推导的提示。
    /// 返回是否变化（变化时触发 `tray_state` 发布）。
    pub fn set_banner(&self, b: Option<Banner>) -> bool {
        let changed = {
            let mut g = lock(&self.banner);
            let changed = *g != b;
            *g = b;
            changed
        };
        if changed {
            self.notify_changed();
        }
        changed
    }

    /// 绑定“聚合状态可能变了”的回调（生产 = 触发 `tray_state` 合并发布；T-0048 遗留）。
    pub fn set_on_change(&self, f: Arc<dyn Fn() + Send + Sync>) {
        *self
            .on_change
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(f);
    }

    /// 通知聚合状态可能变了（回调在锁外调用，回调里可以重新读本服务）。
    pub fn notify_changed(&self) {
        let f = self
            .on_change
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(f) = f {
            f();
        }
    }

    /// 绑定“字幕窗因共享屏幕被隐藏/恢复”的出口（生产 = 旁听 actor 的 `sharing_hidden` 输入）。
    pub fn set_sharing_sink(&self, f: Arc<dyn Fn(bool) + Send + Sync>) {
        *self
            .sharing_sink
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(f);
    }

    /// 字幕窗因 `subtitle.hide_when_sharing` 被隐藏（`true`）或恢复（`false`）；未绑定时静默。
    pub fn report_sharing_hidden(&self, hidden: bool) {
        let f = self
            .sharing_sink
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(f) = f {
            f(hidden);
        }
    }

    /// “本次不保存历史”横幅（会话库打不开 / 运行中写库失败）；`None` = 撤下。返回是否变化。
    pub fn set_storage_banner(&self, b: Option<Banner>) -> bool {
        let changed = {
            let mut g = lock(&self.storage_banner);
            let changed = *g != b;
            *g = b;
            changed
        };
        if changed {
            self.notify_changed();
        }
        changed
    }

    /// 当前对外横幅（前端同一时刻最多显示 1 条）：权限、模型缺失最优先（没有它们连会议都开不了），
    /// 其次“本次不保存历史”，最后虚拟麦。
    pub fn banner(&self) -> Option<Banner> {
        let listen_perm = lock(&self.listen_perm_banner).clone();
        let ext = lock(&self.banner).clone();
        // #153 的听权限横幅是权限类：与引导横幅同槽竞争时优先（它描述“现在没在录”的即时事实）。
        let ext = listen_perm.or(ext);
        let storage = lock(&self.storage_banner).clone();
        match (ext, storage) {
            (Some(e), _) if matches!(e.kind, BannerKind::Perm | BannerKind::Model) => Some(e),
            (_, Some(s)) => Some(s),
            (e, None) => e,
        }
    }

    /// 在撤销日志上做事（持锁）；`now_ms` 同一时钟。
    pub fn with_undo<R>(&self, f: impl FnOnce(&mut UndoLog, u64) -> R) -> R {
        let now = self.now_ms();
        f(&mut lock(&self.undo), now)
    }

    /// 记一次使用（只记 `scene.*` / `phrase.*`，见 `ptt_core::scene::mru_tracked`）。
    pub fn touch(&self, id: &str) {
        if ptt_core::scene::mru_tracked(id) {
            let now = self.now_ms();
            lock(&self.mru).touch(id, now);
        }
    }

    /// 当前 MRU 快照（排序用）。
    pub fn mru(&self) -> Mru {
        lock(&self.mru).mru.clone()
    }

    /// 立刻写盘（会话结束/退出）。
    pub fn flush(&self) {
        let now = self.now_ms();
        lock(&self.mru).flush(now);
    }

    /// 记录并返回 `scene_changed` 是否需要发（状态与上次发出的不同）。
    pub fn scene_state_changed(&self, cur: Option<String>, dirty: bool) -> bool {
        let mut g = lock(&self.last_scene);
        let next = Some((cur, dirty));
        let changed = *g != next;
        *g = next;
        changed
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn clock() -> (Arc<AtomicU64>, NowFn) {
        let t = Arc::new(AtomicU64::new(1_000_000));
        let t2 = Arc::clone(&t);
        (t, Arc::new(move || t2.load(Ordering::SeqCst)))
    }

    #[test]
    fn quick_mru_debounces_writes_and_keeps_other_state_keys() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(&p, r#"{"state_version":1,"tier":"B"}"#).unwrap();
        let (t, now) = clock();
        let q = QuickService::new(Some(p.clone())).with_clock(now);
        q.touch("scene.a");
        // 首次立即写盘，其它键保留
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["tier"], json!("B"));
        assert_eq!(v["quick_mru"][0]["id"], json!("scene.a"));
        // 防抖：间隔内的使用只记内存
        t.fetch_add(500, Ordering::SeqCst);
        q.touch("scene.b");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["quick_mru"].as_array().unwrap().len(), 1);
        assert_eq!(q.mru().entries()[0].id, "scene.b");
        // flush（会话结束/退出）写盘
        q.flush();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["quick_mru"].as_array().unwrap().len(), 2);
        assert_eq!(v["state_version"], json!(1));
        // 重启：读回
        let again = QuickService::new(Some(p));
        assert_eq!(again.mru().entries()[0].id, "scene.b");
    }

    #[test]
    fn quick_mru_only_tracks_scene_and_phrase_and_works_without_path() {
        let q = QuickService::new(None);
        q.touch("cmd.session.start");
        q.touch("scene.save_current");
        assert!(q.mru().entries().is_empty());
        q.touch("phrase.p1");
        assert_eq!(q.mru().entries().len(), 1);
        q.flush();
    }

    #[test]
    fn quick_mru_corrupt_state_file_is_ignored_and_rewritten() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(&p, "{ not json").unwrap();
        let q = QuickService::new(Some(p.clone()));
        assert!(q.mru().entries().is_empty());
        q.touch("scene.x");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["quick_mru"][0]["id"], json!("scene.x"));
    }

    #[test]
    fn quick_health_banner_and_scene_change_tracking() {
        let q = QuickService::new(None);
        assert_eq!(q.health(), ListenHealth::Ok);
        assert!(q.set_health(ListenHealth::TooQuiet));
        assert!(!q.set_health(ListenHealth::TooQuiet));
        assert!(q.scene_state_changed(None, false));
        assert!(!q.scene_state_changed(None, false));
        assert!(q.scene_state_changed(Some("a".into()), true));
        assert!(q.banner().is_none());
    }

    fn counter(q: &QuickService) -> Arc<std::sync::atomic::AtomicUsize> {
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n2 = Arc::clone(&n);
        q.set_on_change(Arc::new(move || {
            n2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }));
        n
    }

    #[test]
    fn storage_banner_sits_between_perm_and_vmic_and_does_not_overwrite() {
        let q = QuickService::new(None);
        let n = counter(&q);
        let mk = |kind| Banner {
            kind,
            text: "x".into(),
            action: crate::quick::BannerAction {
                label: "l".into(),
                cmd: "c".into(),
            },
        };
        assert!(q.set_storage_banner(Some(mk(BannerKind::Storage))));
        assert!(!q.set_storage_banner(Some(mk(BannerKind::Storage))));
        assert_eq!(q.banner().map(|b| b.kind), Some(BannerKind::Storage));
        // 虚拟麦让位于“不保存历史”；权限/模型优先于它。
        q.set_banner(Some(mk(BannerKind::Vmic)));
        assert_eq!(q.banner().map(|b| b.kind), Some(BannerKind::Storage));
        q.set_banner(Some(mk(BannerKind::Model)));
        assert_eq!(q.banner().map(|b| b.kind), Some(BannerKind::Model));
        // 撤下 storage 后外部横幅原样还在（没被覆盖）。
        assert!(q.set_storage_banner(None));
        assert_eq!(q.banner().map(|b| b.kind), Some(BannerKind::Model));
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 4);
    }

    fn banner(text: &str) -> Banner {
        Banner {
            kind: crate::quick::BannerKind::Perm,
            text: text.into(),
            action: crate::quick::BannerAction {
                label: "去授权".into(),
                cmd: "cmd.window.settings".into(),
            },
        }
    }

    fn status_snap(
        permission: SystemAudioPermission,
        source: ListenSourceActual,
    ) -> ListenStatusSnap {
        ListenStatusSnap {
            permission: crate::quick::PermissionSnap {
                system_audio: permission,
            },
            source,
            stream: crate::quick::StreamSnap {
                last_frame_at: None,
                frames_1s: 0,
                nonzero_rms_1s: 0.0,
                silent_ms: None,
                silent_frames_after_ms: 60_000,
            },
        }
    }

    /// AUD-5：权限缺失同一句「听不到系统声音」；`not_determined` / `unknown` 共用文案与动作；
    /// 麦克风兜底换成兜底句；`granted` / `not_applicable` 不出现；`CaptureFailed` 不得挂「去授权」。
    #[test]
    fn listen_permission_banner_covers_missing_and_fallback_without_stealing_capture_failed() {
        let q = QuickService::new(None);
        let fact = crate::tray::text("overlay.restricted.fact");
        let mic = crate::tray::text("overlay.restricted.mic_fallback");

        assert!(q.set_listen_status(Some(status_snap(
            SystemAudioPermission::NotDetermined,
            ListenSourceActual::None
        ))));
        let b = q.banner().expect("not_determined 应有权限横幅");
        assert_eq!(b.kind, BannerKind::Perm);
        assert_eq!(b.text, fact);
        assert_eq!(b.action.cmd, "cmd.window.permissions");
        assert_eq!(
            b.action.label,
            crate::tray::text("overlay.restricted.action")
        );

        // unknown 与 not_determined 同一句、同一动作（快照仍区分，见 listen/status.rs 单测）。
        assert!(q.set_listen_status(Some(status_snap(
            SystemAudioPermission::Unknown,
            ListenSourceActual::None
        ))));
        assert_eq!(q.banner().map(|b| b.text), Some(fact));
        assert_eq!(
            q.listen_status().map(|s| s.permission.system_audio),
            Some(SystemAudioPermission::Unknown),
            "快照保留 unknown"
        );

        // 麦克风兜底：同一横幅槽，换兜底句。
        assert!(q.set_listen_status(Some(status_snap(
            SystemAudioPermission::Denied,
            ListenSourceActual::Microphone
        ))));
        assert_eq!(q.banner().map(|b| b.text), Some(mic));

        // 授权 / room：无横幅。
        assert!(q.set_listen_status(Some(status_snap(
            SystemAudioPermission::Granted,
            ListenSourceActual::SystemAudio
        ))));
        assert!(q.banner().is_none());
        assert!(q.set_listen_status(Some(status_snap(
            SystemAudioPermission::NotApplicable,
            ListenSourceActual::Microphone
        ))));
        assert!(q.banner().is_none());

        // 采集死掉（CaptureFailed）：由既有失败横幅承载，不出现「去授权」。
        q.set_listen_status(Some(status_snap(
            SystemAudioPermission::Denied,
            ListenSourceActual::None,
        )));
        assert!(q.banner().is_some());
        q.set_health(ListenHealth::CaptureFailed);
        q.set_listen_status(Some(status_snap(
            SystemAudioPermission::Denied,
            ListenSourceActual::None,
        )));
        assert!(
            q.banner().is_none(),
            "CaptureFailed 不得渲染权限横幅（AUD-5）"
        );
        assert!(q.listen_status().is_some(), "权限事实本身仍保留在快照里");
    }

    #[test]
    fn clearing_listen_status_drops_snapshot_and_banner() {
        let q = QuickService::new(None);
        let n = counter(&q);
        q.set_listen_status(Some(status_snap(
            SystemAudioPermission::Denied,
            ListenSourceActual::None,
        )));
        assert!(q.listen_status().is_some());
        assert!(q.banner().is_some());

        assert!(q.set_listen_status(None));
        assert!(q.listen_status().is_none());
        assert!(q.banner().is_none(), "没在听就撤下权限横幅");
        assert!(!q.set_listen_status(None), "重复清空不算变化");
        assert!(n.load(Ordering::SeqCst) >= 2);
    }

    #[test]
    fn listen_health_change_hook_fires_only_on_actual_change() {
        use std::sync::atomic::Ordering::SeqCst;
        let q = QuickService::new(None);
        let n = counter(&q);
        assert!(!q.set_health(ListenHealth::Ok), "初值 ok，重复 ok 不算变化");
        assert_eq!(n.load(SeqCst), 0);
        assert!(q.set_health(ListenHealth::Idle));
        assert_eq!(n.load(SeqCst), 1);
        assert!(!q.set_health(ListenHealth::Idle));
        assert_eq!(n.load(SeqCst), 1, "同值不重复触发 tray_state 发布");
        assert!(q.set_health(ListenHealth::Ok));
        assert_eq!(n.load(SeqCst), 2);
    }

    #[test]
    fn listen_health_banner_hook_fires_only_on_actual_change() {
        use std::sync::atomic::Ordering::SeqCst;
        let q = QuickService::new(None);
        let n = counter(&q);
        assert!(!q.set_banner(None));
        assert_eq!(n.load(SeqCst), 0);
        assert!(q.set_banner(Some(banner("a"))));
        assert!(!q.set_banner(Some(banner("a"))));
        assert_eq!(n.load(SeqCst), 1);
        assert!(q.set_banner(Some(banner("b"))));
        assert!(q.set_banner(None));
        assert_eq!(n.load(SeqCst), 3);
    }

    #[test]
    fn listen_health_hook_may_read_service_without_deadlock() {
        let q = Arc::new(QuickService::new(None));
        let q2 = Arc::clone(&q);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = Arc::clone(&seen);
        q.set_on_change(Arc::new(move || {
            // 发布器会在回调里重新读取 health/banner：不得在持锁时回调。
            lock(&s2).push((q2.health(), q2.banner().is_some()));
        }));
        q.set_health(ListenHealth::TooQuiet);
        q.set_banner(Some(banner("x")));
        assert_eq!(
            *lock(&seen),
            vec![
                (ListenHealth::TooQuiet, false),
                (ListenHealth::TooQuiet, true)
            ]
        );
    }

    #[test]
    fn listen_health_sharing_report_goes_to_bound_sink_and_is_silent_when_unbound() {
        let q = QuickService::new(None);
        q.report_sharing_hidden(true); // 未绑定：静默
        let got = Arc::new(Mutex::new(Vec::new()));
        let g2 = Arc::clone(&got);
        q.set_sharing_sink(Arc::new(move |b| lock(&g2).push(b)));
        q.report_sharing_hidden(true);
        q.report_sharing_hidden(false);
        assert_eq!(*lock(&got), vec![true, false]);
    }
}
