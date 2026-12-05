//! 无设备闭环 e2e（N-230）：真实 `compose` + mock 平台；麦克风持续送“人声”（300Hz 正弦），抓虚拟麦写入端还原成播出时间线，
//! 逐 100ms 窗口分析并逐环诊断（麦克风采集 → 直通决策 → 写入虚拟麦 → 降噪/门限(原声能量) → 回采连续性，见 `loopback_analysis`）。
//! 两类用例：**健康场景必须全绿**；**故障注入场景必须变红且指出出错的那一环**（先红后绿，证明自测有灵敏度）。
//! 复现用户真机症状“开头有声、之后一片寂静、只剩合成译音”：`fault_*` 场景。全部不依赖会话。
//! `PTT_LOOP_OUT=<目录>` 时每个场景写 WAV 与 JSON（`scripts/closed-loop-test.sh` 用；不入库，只含数值与环名，无任何文本内容）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ptt_app::listen::fakes::wait_until;
use ptt_app::loopback_analysis::{
    analyze, diagnose, first_failed, tone_fraction, write_wav, Level, Span, Stage, StageFacts,
};
use ptt_app::speak::commands as cmds;
use ptt_app::speak::hotkeys::HK_HOLD;
use ptt_platform::{AudioFrame, FrameSource};
use serde_json::json;

const TONE_HZ: f32 = 300.0;

fn auto() -> Opts {
    Opts {
        patch: json!({"speak": {"passthrough": "auto"}}),
        grant_mic: true,
        ..Opts::default()
    }
}

fn pass_state(r: &Rig) -> String {
    r.root.state.passthrough_state().state_str().to_string()
}

fn el(t0: Instant) -> u64 {
    t0.elapsed().as_millis() as u64
}

/// 后台持续送 100ms“人声”；采样率/声道可在运行中切换（模拟蓝牙 A2DP↔HFP）。
/// 每次送帧的名义时长（毫秒）：`Talker` 每轮送 100 ms 的声音。
const CHUNK_MS: u64 = 100;

struct Talker {
    stop: Arc<AtomicBool>,
    rate: Arc<AtomicU32>,
    channels: Arc<AtomicU32>,
    pushed: Arc<AtomicU64>,
    /// 每一轮送帧的墙钟时刻（无论 `push_frame` 是否收下）：本次送入的声音时长 = 落在期望区间内的轮数 × `CHUNK_MS`。
    attempts: Arc<Mutex<Vec<Instant>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Talker {
    fn start(r: &Rig, rate: u32, channels: u32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let rate_a = Arc::new(AtomicU32::new(rate));
        let ch_a = Arc::new(AtomicU32::new(channels));
        let pushed = Arc::new(AtomicU64::new(0));
        let attempts = Arc::new(Mutex::new(Vec::new()));
        let (s, ra, ca, pu, mic, att, writer) = (
            stop.clone(),
            rate_a.clone(),
            ch_a.clone(),
            pushed.clone(),
            r.mock.mic.clone(),
            attempts.clone(),
            r.writer.clone(),
        );
        // E-19：送帧必须用**独立线程 + std 睡眠**，不能用 tokio 定时器——被测管线的任务与定时器
        // 在同一个 runtime 里，满载时 tokio 定时器会被拖到接近一整块（实测 98 ms），
        // 那会让“时间线里的亚块空档”只在反映测试自身的调度饥饿，断言就失去意义。
        let task = tokio::task::spawn_blocking(move || {
            let mut t = 0f64;
            while !s.load(Ordering::SeqCst) {
                let (rt, ch) = (ra.load(Ordering::SeqCst), ca.load(Ordering::SeqCst) as u16);
                let n = (rt / 10) as usize;
                let mut v = Vec::with_capacity(n * usize::from(ch));
                for _ in 0..n {
                    let x =
                        (0.3 * (2.0 * std::f64::consts::PI * f64::from(TONE_HZ) * t).sin()) as f32;
                    t += 1.0 / f64::from(rt);
                    for _ in 0..ch {
                        v.push(x);
                    }
                }
                let at = std::time::Instant::now();
                att.lock().unwrap().push(at);
                if mic.push_frame(AudioFrame {
                    samples: v.into(),
                    sample_rate: rt,
                    channels: ch,
                    ts_mono_ns: 0,
                    source: FrameSource::Mic,
                }) {
                    pu.fetch_add(1, Ordering::SeqCst);
                    // issue #34：滞后以“送入时刻”为基准；只记真正被采集端收下的块。
                    writer.note_push(at, CHUNK_MS);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        Self {
            stop,
            rate: rate_a,
            channels: ch_a,
            pushed,
            attempts,
            task,
        }
    }
    fn set_format(&self, rate: u32, ch: u32) {
        self.rate.store(rate, Ordering::SeqCst);
        self.channels.store(ch, Ordering::SeqCst);
    }
    /// 返回（被麦克风收下的帧数，每轮送帧的墙钟时刻）。
    async fn stop(self) -> (u64, Vec<Instant>) {
        self.stop.store(true, Ordering::SeqCst);
        // 允许丢弃：等待后台任务/线程结束，结果不参与断言
        let _ = self.task.await;
        let at = self.attempts.lock().unwrap().clone();
        (self.pushed.load(Ordering::SeqCst), at)
    }
}

/// 每 50ms 采样一次直通决策（状态+原因）——“直通决策”那一环的证据。
struct Sampler {
    stop: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<(u64, String, bool)>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Sampler {
    fn start(r: &Rig, t0: Instant) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Mutex::new(Vec::new()));
        let (s, l) = (stop.clone(), log.clone());
        let st = r.root.state.clone();
        let mic = r.mock.mic.clone();
        let task = tokio::spawn(async move {
            while !s.load(Ordering::SeqCst) {
                let p = st.passthrough_state();
                let tag = match p.reason() {
                    Some(x) => format!("{}/{}", p.state_str(), x.as_str()),
                    None => p.state_str().to_string(),
                };
                l.lock().unwrap().push((el(t0), tag, mic.is_active()));
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        Self { stop, log, task }
    }
    async fn finish(self) -> Vec<(u64, String, bool)> {
        self.stop.store(true, Ordering::SeqCst);
        // 允许丢弃：等待后台任务/线程结束，结果不参与断言
        let _ = self.task.await;
        let v = self.log.lock().unwrap().clone();
        v
    }
}

struct Outcome {
    stages: Vec<Stage>,
    failed: Option<&'static str>,
    /// issue #34：写入滞后（per_block ms，cumulative ms，最差块的送入时刻 ms）。
    write_lag: (u64, u64, u64),
}

/// 收尾：停声源与采样 → 还原时间线 → 逐环诊断 → 按需落盘。`spans` = 期望原声连续有声的区间。
async fn finish(
    name: &str,
    r: &Rig,
    t0: Instant,
    talker: Talker,
    sampler: Sampler,
    spans: &[Span],
) -> Outcome {
    let (frames, attempts) = talker.stop().await;
    let log = sampler.finish().await;
    let sub_block_gaps = r.writer.sub_block_gaps(t0);
    let ranges: Vec<(u64, u64)> = spans.iter().map(|s| (s.start_ms, s.end_ms)).collect();
    let write_stalls = r.writer.write_stalls_in(t0, &ranges);
    // issue #34：真正要守的产品保证是“写端不落后于生产者”。用每块送入时刻做基准，
    // 生产者调度抖动（整轮晚到）不会计入；写端卡住时积压会立刻超限。
    let write_lag = r.writer.write_lags(t0, &ranges);
    // 写入比例的分母 = 期望区间内**实际送入**虚拟麦链路的声音时长（送帧轮数 × 100 ms），不是墙钟时长。
    // 送帧线程在共享 runner 上会整体迟到（实测每轮多出约 90 ms），墙钟分母会把“送晚了”误判成“没写进去”；
    // 而管线真正丢数据（写掉一半、整段不写）仍会使写入/送入比例明显低于 0.8，照样判红。
    let delivered_ms = attempts
        .iter()
        .filter(|at| {
            let ms = at.saturating_duration_since(t0).as_millis() as u64;
            spans.iter().any(|s| ms >= s.start_ms && ms < s.end_ms)
        })
        .count() as u64
        * CHUNK_MS;
    let written_ms = r.writer.written_ms_in(t0, &ranges);
    let written_vs_input = if delivered_ms == 0 {
        1.0
    } else {
        (written_ms as f32 / delivered_ms as f32).min(1.0)
    };
    let written_vs_wall = r.writer.written_ratio(t0, &ranges);
    // 连续性只看**音频内容**（按写入顺序拼接、只取期望有声区间），不看块到达的墙钟间隔：
    // 送帧线程晚一轮不应被当成断流，设计内暂停（翻译/键入）也不会混进来。
    let tl = r.writer.audio_timeline(t0, &ranges);
    let a = analyze(&tl, 24_000);
    let in_spans = |ms: u64| spans.iter().any(|s| ms >= s.start_ms && ms < s.end_ms);
    let (mut inside, mut passing) = (0u32, 0u32);
    let mut blocked: std::collections::BTreeMap<String, u32> = Default::default();
    let (mut pass_n, mut pass_mic) = (0u32, 0u32);
    for (ms, tag, mic_on) in &log {
        if tag == "passing" {
            pass_n += 1;
            pass_mic += u32::from(*mic_on);
        }
        if in_spans(*ms) {
            inside += 1;
            if tag == "passing" {
                passing += 1;
            } else {
                *blocked.entry(tag.clone()).or_default() += 1;
            }
        }
    }
    let facts = StageFacts {
        mic_open: (pass_n > 0).then_some(pass_mic * 10 >= pass_n * 9),
        mic_frames: Some(frames),
        passing_ratio: Some(passing as f32 / inside.max(1) as f32),
        blocked_by: blocked.into_iter().max_by_key(|(_, n)| *n).map(|(k, _)| k),
        written_ratio: Some(written_vs_input),
        tone_fraction: Some(tone_fraction(&tl, 24_000, TONE_HZ, &[])),
    };
    let stages = diagnose(&facts, &a, &[]);
    let failed = first_failed(&stages).map(|s| s.name);
    eprintln!(
        "[closed-loop] {name}: 出错环节={failed:?} peak={:.1}dBFS 写入滞后={:?}ms（最差块送入@{}ms） \
         亚块空档={:?} 写端断流={:?} 写入/送入={:.0}%（送入 {delivered_ms} ms，写入 {written_ms} ms；参考墙钟比 {:.0}%）",
        a.peak_dbfs,
        (write_lag.0, write_lag.1),
        write_lag.2,
        sub_block_gaps,
        write_stalls,
        written_vs_input * 100.0,
        written_vs_wall * 100.0
    );
    for s in &stages {
        eprintln!("    {:?} {} — {}", s.level, s.name, s.detail);
    }
    if let Ok(dir) = std::env::var("PTT_LOOP_OUT") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_wav(&dir.join(format!("{name}.wav")), &tl, 24_000).unwrap();
        let j = json!({"scene": name, "failed_stage": failed, "stages": stages,
            "peak_dbfs": a.peak_dbfs, "duration_ms": a.duration_ms, "active_ratio": a.active_ratio,
            "sub_block_gaps": {"count": sub_block_gaps.0, "worst_ms": sub_block_gaps.1},
            "write_stalls": {"count": write_stalls.0, "worst_ms": write_stalls.1},
            "write_lag": {"per_block_ms": write_lag.0, "cumulative_ms": write_lag.1,
                "worst_push_ms": write_lag.2}});
        std::fs::write(dir.join(format!("{name}.json")), j.to_string()).unwrap();
    }
    Outcome {
        stages,
        failed,
        write_lag,
    }
}

fn assert_green(o: &Outcome) {
    assert_stages_green(o);
    // issue #34：判红依据改为“写端相对生产者送入的滞后”，不再是块到达间隔或写入时长/墙钟时长。
    // 送帧线程在共享 runner 上可能整轮迟到（亚块空档、墙钟比都会因此变差），那不算应用卡顿；
    // 只要每块写出时“这块最新样本是什么时候送入的”没有超过 150 ms，且任一时刻积压不超过 150 ms，
    // 写端就没有落后于生产者。真正的 200 ms 卡顿会让两个值都超限。
    let (per_block, _cumulative, _worst_at) = o.write_lag;
    let bound = common::CollectWriter::STALL_GAP_MS;
    assert!(
        per_block <= bound,
        "单块写入滞后 {per_block} ms 超过 {bound} ms：写端落后于生产者（送入→写出耗时过长）"
    );
    assert_no_backlog(o);
}

/// 只断言“写端没有落后于生产者”的积压口径，不断言单块送入→写出。
///
/// `per_block` 从送帧线程的 `push_frame` 一路量到虚拟麦写入，中间跨了
/// “广播 → tokio 转发任务 → 直通 worker 线程”两跳。共享 macOS runner 上一次线程唤醒
/// 就能被推迟约 100 ms（实测送帧线程每轮 100 ms 睡成约 190 ms），两跳叠加会让**单块**
/// 稳定超过 150 ms，而与应用是否卡顿无关：CI 上四次运行的最差块分别落在
/// 送入后 5188/4175/7545/3851 ms 的随机位置，不是 2s/4s/6s 的切换点，且积压始终是
/// 115 ms（与本机一致）、写入/送入 100%。所以对会穿越完整采集链路的场景只用积压判红：
/// 生产者与写端同时被调度推迟时积压不变，写端真落后（现建重采样器、丢帧后补写）时积压才上升。
fn assert_writer_keeps_up(o: &Outcome) {
    assert_stages_green(o);
    assert_no_backlog(o);
}

fn assert_stages_green(o: &Outcome) {
    assert!(
        o.failed.is_none(),
        "健康场景应全绿，出错环节 {:?}：{:?}",
        o.failed,
        o.stages
            .iter()
            .filter(|s| s.level == Level::Red)
            .map(|s| s.detail.clone())
            .collect::<Vec<_>>()
    );
}

fn assert_no_backlog(o: &Outcome) {
    let (_, cumulative, _worst_at) = o.write_lag;
    let bound = common::CollectWriter::STALL_GAP_MS;
    assert!(
        cumulative <= bound,
        "累计积压 {cumulative} ms 超过 {bound} ms：写端没有跟上生产者（已送入但未写出的音频过多）"
    );
}

async fn ready(r: &Rig) {
    assert!(wait_until(8, || r.mock.mic.is_active()).await);
    assert!(wait_until(8, || pass_state(r) == "passing").await);
}

fn whole(end: u64) -> Vec<Span> {
    vec![Span {
        start_ms: 300,
        end_ms: end.saturating_sub(100),
    }]
}

// ───────────── 健康场景（必须全绿） ─────────────

#[tokio::test]
async fn closed_loop_passthrough_steady_speech_is_continuous() {
    let r = rig(auto()).await;
    ready(&r).await;
    r.writer.start_recording();
    let t0 = Instant::now();
    let (t, s) = (Talker::start(&r, 16_000, 1), Sampler::start(&r, t0));
    tokio::time::sleep(Duration::from_millis(6_000)).await;
    assert_green(&finish("passthrough_steady", &r, t0, t, s, &whole(6_000)).await);
    r.shutdown();
}

#[tokio::test]
async fn closed_loop_passthrough_survives_hold_translation() {
    let r = rig(auto()).await;
    let rt = r.root.speak.as_ref().expect("发言运行时").clone();
    ready(&r).await;
    r.writer.start_recording();
    let t0 = Instant::now();
    let (t, s) = (Talker::start(&r, 16_000, 1), Sampler::start(&r, t0));
    tokio::time::sleep(Duration::from_millis(3_000)).await;

    let press = el(t0);
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(wait_until(5, || pass_state(&r) == "translating").await);
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    assert!(wait_until(10, || !r.confirm_requests().is_empty()).await);
    let before = r.writer.samples.load(Ordering::SeqCst);
    cmds::confirm_send(&rt, None, None);
    assert!(wait_until(15, || r.writer.samples.load(Ordering::SeqCst) > before).await);
    r.settle_idle().await;
    assert!(
        wait_until(5, || pass_state(&r) == "passing").await,
        "按键翻译结束后必须自动回直通，当前 {}",
        pass_state(&r)
    );
    let resume1 = el(t0);
    tokio::time::sleep(Duration::from_millis(3_000)).await;
    let end = el(t0);
    let spans = [
        Span {
            start_ms: 300,
            end_ms: press.saturating_sub(100),
        },
        Span {
            start_ms: resume1 + 500,
            end_ms: end.saturating_sub(150),
        },
    ];
    assert_green(&finish("passthrough_hold", &r, t0, t, s, &spans).await);
    r.shutdown();
}

#[tokio::test]
async fn closed_loop_passthrough_survives_mic_rate_switch() {
    let r = rig(auto()).await;
    ready(&r).await;
    r.writer.start_recording();
    let t0 = Instant::now();
    let (t, s) = (Talker::start(&r, 48_000, 2), Sampler::start(&r, t0));
    for (rate, ch) in [(48_000, 2), (16_000, 1), (44_100, 1), (8_000, 1)] {
        t.set_format(rate, ch);
        tokio::time::sleep(Duration::from_millis(2_000)).await;
    }
    // 统计从 1.2s 起：首帧可能在 `ptt-rate-prewarm` 还没交到 48k 时就到了，那一帧会被丢弃
    // （预热未完成时丢帧等待，见 §14.3），是一次性启动瞬态；本场景测的是**切换**，
    // 三次切换（2s/4s/6s）都在区间内，都必须命中预建件、不得积压。
    // 本场景只按积压判红：单块送入→写出跨两跳调度，共享 runner 上单块本身就会超 150 ms
    // （见 `assert_writer_keeps_up` 的说明），而切换的真实症状是积压上升或写入比例下降。
    let spans = vec![Span {
        start_ms: 1_200,
        end_ms: 7_900,
    }];
    assert_writer_keeps_up(&finish("passthrough_rate_switch", &r, t0, t, s, &spans).await);
    r.shutdown();
}

// ───────────── 默认状态（装好就用，没开会话、没选模式）：只直通不翻译，原声必须到虚拟麦 ─────────────

/// 用户裁定的默认状态：打开应用只做原声直通；不开会话、不按键，译音/确认窗都不应出现，原声必须整段到虚拟麦。
/// 旧版（498f6b7 之前，直通依赖会话）在这里必须是红的——这就是用户 rc1 真机的症状。
#[tokio::test]
async fn closed_loop_default_state_no_session_original_voice_reaches_virtual_mic_without_translation(
) {
    let r = rig(auto()).await;
    // 事件驱动等就绪：直通状态是 compose 即 passing，但麦克风由 100ms 轮询才打开——必须等到麦克风真开了再开始计时，
    // 否则满载时首段静音被算进时间线（5.4s 偶发红）。上限放宽到 15s，条件成立即返回。
    // E-23：超时不能被丢弃——旧版“直通依赖会话”的症状正是这里等不到就绪，若继续往下跑只会得到更难懂的红。
    assert!(
        wait_until(15, || pass_state(&r) == "passing" && r.mock.mic.is_active()).await,
        "默认状态 15s 内未就绪（passing + 麦克风打开）：装好即用的原声直通必须自动开麦（旧版直通依赖会话的回归）"
    );
    r.writer.start_recording();
    let t0 = Instant::now();
    let (t, s) = (Talker::start(&r, 16_000, 1), Sampler::start(&r, t0));
    tokio::time::sleep(Duration::from_millis(5_000)).await;
    assert!(
        r.confirm_requests().is_empty(),
        "默认状态不得出现确认窗/译音"
    );
    let o = finish("default_state_no_session", &r, t0, t, s, &whole(5_000)).await;
    assert_green(&o);
    r.shutdown();
}

// ───────────── 故障注入（必须变红，并指出出错那一环）：证明自测不是“只有绿的断言” ─────────────

/// 直通被配置关掉（`speak.passthrough=off`）：开头从来没有原声。红，出错环 = 直通决策（config_off）。
#[tokio::test]
async fn fault_passthrough_config_off_is_reported_at_decision_stage() {
    let r = rig(Opts {
        patch: json!({"speak": {"passthrough": "off"}}),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.writer.start_recording();
    let t0 = Instant::now();
    let t = Talker::start(&r, 16_000, 1);
    let s = Sampler::start(&r, t0);
    tokio::time::sleep(Duration::from_millis(3_000)).await;
    let o = finish("fault_config_off", &r, t0, t, s, &whole(3_000)).await;
    assert!(o.failed.is_some(), "关闭直通必须红：{:?}", o.stages);
    assert!(
        o.stages
            .iter()
            .any(|s| s.level == Level::Red && s.detail.contains("config_off")),
        "{:?}",
        o.stages
    );
    r.shutdown();
}

/// 虚拟麦写入端中途失效且重开也失败（设备被拔/驱动掉线）：决策仍“直通中”，但数据写不进去。红，出错环 = 写入虚拟麦。
#[tokio::test]
async fn fault_virtual_mic_dies_mid_stream_is_reported_at_write_stage() {
    let r = rig(auto()).await;
    ready(&r).await;
    r.writer.start_recording();
    let t0 = Instant::now();
    let (t, s) = (Talker::start(&r, 16_000, 1), Sampler::start(&r, t0));
    tokio::time::sleep(Duration::from_millis(2_000)).await;
    r.writer.dead.store(true, Ordering::SeqCst); // 故障注入
    r.opener.fail.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(4_000)).await;
    let o = finish("fault_vmic_dies", &r, t0, t, s, &whole(6_000)).await;
    assert_eq!(o.failed, Some("写入虚拟麦"), "{:?}", o.stages);
    r.shutdown();
}

// ───────────── A-02/E-19：写端断流检测口径（控制样本） ─────────────

/// 控制样本：检测口径本身要能把 150ms/200ms/2s 的托音判红、把连续写入判绿。
/// 旧的 `sub_block_gaps` 只统计 <100ms 空档（且 cursor 在 >100ms 时复位），200ms 托音实测报 `worst=0`；
/// 因此断流统计必须**覆盖全部空档、不设上限**，与时间线合并阈值（100ms）分开。
#[test]
fn write_stall_detector_flags_150ms_200ms_and_2s_gaps_but_not_contiguous_audio() {
    let block: Vec<i16> = vec![1000; 240]; // 10ms @24k
    let build = |stall_ms: u64| {
        let w = CollectWriter::default();
        let t0 = Instant::now();
        for i in 0..10 {
            w.record_chunk_at(t0 + Duration::from_millis(i * 10), block.clone());
        }
        if stall_ms > 0 {
            for i in 0..10 {
                w.record_chunk_at(
                    t0 + Duration::from_millis(100 + stall_ms + i * 10),
                    block.clone(),
                );
            }
        }
        (w, t0)
    };
    // 已知好样本（连续写入）：不得报断流。
    let (w, t0) = build(0);
    let (n, worst) = w.write_stalls(t0);
    assert_eq!(n, 0, "连续写入不得判为断流（worst={worst}ms）");
    assert!(worst < CollectWriter::STALL_GAP_MS, "worst={worst}");
    // 150ms（阈值）与 200ms（用户实测可听托音）都必须判红。
    for stall in [150u64, 200] {
        let (w, t0) = build(stall);
        let (n, worst) = w.write_stalls(t0);
        assert_eq!(n, 1, "{stall}ms 托音必须被检出（worst={worst}ms）");
        assert!(worst >= stall, "worst={worst}ms < {stall}ms");
    }
    // 2s 级长中断同样必须判红（旧口径会直接复位 cursor 后当无事发生）。
    let (w, t0) = build(2_000);
    let (n, worst) = w.write_stalls(t0);
    assert_eq!(n, 1, "2s 托音必须被检出（worst={worst}ms）");
    assert!(worst >= 2_000, "worst={worst}ms");

    // 区间口径本身：同一份数据，设计内的暂停（区间外）不算断流；区间内的 200ms 托音仍必须红。
    let spans = [(0u64, 100u64)];
    let (w, t0) = build(200);
    assert_eq!(
        w.write_stalls_in(t0, &spans),
        (0, 0),
        "暂停落在期望连续区间外（翻译/键入）时不得算断流"
    );
    let spans = [(0u64, 400u64)];
    let (n, worst) = w.write_stalls_in(t0, &spans);
    assert_eq!(n, 1, "区间内的 200ms 托音必须被检出（worst={worst}ms）");
    assert!(worst >= 200, "worst={worst}ms");
}
