//! 回声自环门控：译音播放期间（及短冷却）把采集样本静音，系统声音与麦克风两条路径都经此处。
//!
//! 与 spec/audio-pipeline §5 的关系：tap 能排除本进程时门控是冗余保险；不能排除（SelfLoopGuard）时是硬兜底。
//! 麦克风路径冷却很短（默认 100ms），避免吞掉用户松开后马上开始的下一句。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatePath {
    Mic,
    System,
}

#[derive(Debug, Clone, Copy)]
pub struct GateCfg {
    pub mute_mic: bool,
    pub mute_system: bool,
    /// 系统声音路径：播放结束后继续静音的毫秒数（`audio.cooldown_ms`，默认 400）。
    pub system_cooldown_ms: u64,
    /// 麦克风路径冷却（默认 100）。
    pub mic_cooldown_ms: u64,
}

impl Default for GateCfg {
    fn default() -> Self {
        Self {
            mute_mic: true,
            mute_system: true,
            system_cooldown_ms: 400,
            mic_cooldown_ms: 100,
        }
    }
}

#[derive(Debug)]
pub struct EchoGate {
    cfg: GateCfg,
    /// 系统声音路径冷却（毫秒）：配置 `audio.cooldown_ms` 热更新用（`set_system_cooldown_ms`），初值取 `cfg`。
    sys_cooldown_ms: AtomicU64,
    playing: AtomicBool,
    /// 旁听朗读正在出声的句数（X-06）。与发言侧 `playing` 分开计数：两条链路各自开合，互不清掉对方的标志。
    listen_playing: AtomicU32,
    /// 旁听采集**不能**排除本进程声音（SelfLoopGuard/耳机场景）：此时旁听朗读才需要进门控；
    /// 能排除时不门控，否则朗读期间对方说话会被误静音。由旁听 actor 在 `SelfCheckDone` 时设置。
    listen_self_loop: AtomicBool,
    mic_until_ms: AtomicU64,
    sys_until_ms: AtomicU64,
    muted_mic_frames: AtomicU64,
    muted_sys_frames: AtomicU64,
}

impl EchoGate {
    pub fn new(cfg: GateCfg) -> Self {
        Self {
            cfg,
            sys_cooldown_ms: AtomicU64::new(cfg.system_cooldown_ms),
            playing: AtomicBool::new(false),
            listen_playing: AtomicU32::new(0),
            listen_self_loop: AtomicBool::new(false),
            mic_until_ms: AtomicU64::new(0),
            sys_until_ms: AtomicU64::new(0),
            muted_mic_frames: AtomicU64::new(0),
            muted_sys_frames: AtomicU64::new(0),
        }
    }

    /// 配置热更新：系统声音路径的冷却（`audio.cooldown_ms`）。只影响之后结束的播放。
    pub fn set_system_cooldown_ms(&self, ms: u64) {
        self.sys_cooldown_ms.store(ms, Ordering::SeqCst);
    }

    pub fn begin_playback(&self) {
        self.playing.store(true, Ordering::SeqCst);
    }

    /// 结束播放。`with_cooldown=false` 用于用户打断（硬停，无尾音，新输入优先）。
    pub fn end_playback(&self, now_ms: u64, with_cooldown: bool) {
        self.playing.store(false, Ordering::SeqCst);
        if with_cooldown {
            self.mic_until_ms
                .store(now_ms + self.cfg.mic_cooldown_ms, Ordering::SeqCst);
            self.sys_until_ms.store(
                now_ms + self.sys_cooldown_ms.load(Ordering::SeqCst),
                Ordering::SeqCst,
            );
        } else {
            self.mic_until_ms.store(0, Ordering::SeqCst);
            self.sys_until_ms.store(0, Ordering::SeqCst);
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::SeqCst)
    }

    /// 旁听朗读正在出声且处于自环风险（只静音系统声音路径，不动麦克风路径）。
    pub fn is_listen_playing(&self) -> bool {
        self.listen_playing.load(Ordering::SeqCst) > 0
    }

    /// 旁听采集能否排除本进程声音（`false` = 自环风险，旁听朗读须进门控）。
    pub fn set_listen_self_loop(&self, risk: bool) {
        self.listen_self_loop.store(risk, Ordering::SeqCst);
    }

    /// 当前是否按“自环风险”对待旁听朗读（诊断/装配断言用）。
    pub fn listen_self_loop(&self) -> bool {
        self.listen_self_loop.load(Ordering::SeqCst)
    }

    /// 旁听朗读开始出声。仅在自环风险下生效；返回是否登记了门控（调用方据此配对 `end_listen_playback`）。
    pub fn begin_listen_playback(&self) -> bool {
        if !self.listen_self_loop.load(Ordering::SeqCst) {
            return false;
        }
        self.listen_playing.fetch_add(1, Ordering::SeqCst);
        true
    }

    /// 旁听朗读结束（仅对 `begin_listen_playback` 返回 true 的调用配对）；最后一句结束时给系统路径冷却。
    pub fn end_listen_playback(&self, now_ms: u64) {
        let prev = self
            .listen_playing
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .unwrap_or(0);
        if prev == 1 {
            self.sys_until_ms.fetch_max(
                now_ms + self.sys_cooldown_ms.load(Ordering::SeqCst),
                Ordering::SeqCst,
            );
        }
    }

    pub fn is_muted(&self, path: GatePath, now_ms: u64) -> bool {
        let (enabled, until) = match path {
            GatePath::Mic => (self.cfg.mute_mic, &self.mic_until_ms),
            GatePath::System => (self.cfg.mute_system, &self.sys_until_ms),
        };
        let playing = self.is_playing() || (path == GatePath::System && self.is_listen_playing());
        enabled && (playing || now_ms < until.load(Ordering::SeqCst))
    }

    /// 门控一帧：命中则就地清零（保持时间轴连续）并返回 true。
    pub fn gate_samples(&self, path: GatePath, samples: &mut [f32], now_ms: u64) -> bool {
        if !self.is_muted(path, now_ms) {
            return false;
        }
        samples.iter_mut().for_each(|s| *s = 0.0);
        match path {
            GatePath::Mic => &self.muted_mic_frames,
            GatePath::System => &self.muted_sys_frames,
        }
        .fetch_add(1, Ordering::SeqCst);
        true
    }

    /// 被静音的帧数（诊断页计数：mic, system）。
    pub fn muted_counts(&self) -> (u64, u64) {
        (
            self.muted_mic_frames.load(Ordering::SeqCst),
            self.muted_sys_frames.load(Ordering::SeqCst),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutes_both_paths_while_playing_then_cooldown() {
        let g = EchoGate::new(GateCfg::default());
        let mut b = [0.5_f32; 4];
        assert!(!g.gate_samples(GatePath::Mic, &mut b, 0));
        assert_eq!(b, [0.5; 4]);
        g.begin_playback();
        assert!(g.gate_samples(GatePath::Mic, &mut b, 10));
        assert_eq!(b, [0.0; 4]);
        let mut s = [0.5_f32; 4];
        assert!(g.gate_samples(GatePath::System, &mut s, 10));
        g.end_playback(1000, true);
        // 系统路径冷却 400ms，麦克风 100ms
        assert!(g.is_muted(GatePath::System, 1399));
        assert!(!g.is_muted(GatePath::System, 1400));
        assert!(g.is_muted(GatePath::Mic, 1099));
        assert!(!g.is_muted(GatePath::Mic, 1100));
        assert_eq!(g.muted_counts(), (1, 1));
    }

    #[test]
    fn interrupt_has_no_cooldown() {
        let g = EchoGate::new(GateCfg::default());
        g.begin_playback();
        g.end_playback(500, false);
        assert!(!g.is_muted(GatePath::Mic, 500));
        assert!(!g.is_muted(GatePath::System, 500));
    }

    #[test]
    fn disabled_path_is_never_muted() {
        let g = EchoGate::new(GateCfg {
            mute_system: false,
            ..GateCfg::default()
        });
        g.begin_playback();
        assert!(g.is_muted(GatePath::Mic, 0));
        assert!(!g.is_muted(GatePath::System, 0));
    }
}
