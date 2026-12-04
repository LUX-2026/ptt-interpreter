//! 组合根装配测试·草稿（流式）通道与提前切句（spec/audio-pipeline/01 §2a）：真实 `compose()` + 旁听 actor + 真实草稿线程，
//! 只有“流式引擎”是假的（`FakeDraftFactory`，真模型要真机）；调参走真实的 `tune_snapshot`（`listen.draft_asr` + 档位）。
//! 采集按**真实时间**喂（每 100ms 一块），因为草稿线程有 200ms 节流，贴着时钟才有“说话中”。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

/// UX-8（2026-11-11）：旁听默认关；这些 e2e 用例沿用“显式开启旁听”的旧路径。
async fn rig(opts: Opts) -> Rig {
    let mut opts = opts;
    let mut patch = opts.patch.clone();
    if let Some(obj) = patch.as_object_mut() {
        let listen = obj.entry("listen").or_insert_with(|| serde_json::json!({}));
        if let Some(l) = listen.as_object_mut() {
            l.insert("enabled".into(), serde_json::json!(true));
        }
    }
    opts.patch = patch;
    common::rig(opts).await
}

use std::sync::Arc;
use std::time::Duration;

use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::draft::RuntimeTune;
use ptt_app::listen::fakes::{wait_until, FakeDraftFactory};
use ptt_app::listen::ports::DraftFactory;
use ptt_platform::{AudioFrame, FrameSource};
use serde_json::json;

/// 草稿工厂的“是否启用”读真实调参（与生产 `SherpaDraftFactory` 同口径）。
struct Tuned {
    tune: Arc<RuntimeTune>,
    inner: FakeDraftFactory,
}
impl DraftFactory for Tuned {
    fn enabled(&self) -> bool {
        self.tune.get().draft_enabled
    }
    fn create(&self) -> Result<Box<dyn ptt_asr::StreamingAsr + Send>, ptt_asr::AsrError> {
        self.inner.create()
    }
}

fn rig_with(
    patch: serde_json::Value,
    inner: FakeDraftFactory,
) -> impl std::future::Future<Output = Rig> {
    let tune = Arc::new(RuntimeTune::default());
    rig(Opts {
        patch,
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        draft: Some(Arc::new(Tuned {
            tune: tune.clone(),
            inner,
        })),
        tune: Some(tune),
        ..Opts::default()
    })
}

/// 每 100ms 一块（真实时间）推进 `ms` 毫秒的 220Hz 音（`tone=true`）或静音。
async fn play(r: &Rig, ms: usize, tone: bool) {
    for i in 0..ms / 100 {
        let samples: Vec<f32> = (0..1_600)
            .map(|k| {
                if tone {
                    0.3 * (2.0 * std::f32::consts::PI * 220.0 * (i * 1_600 + k) as f32 / 16_000.0)
                        .sin()
                } else {
                    0.0
                }
            })
            .collect();
        r.mock.capture.push_frame(AudioFrame {
            samples: Arc::from(samples),
            sample_rate: 16_000,
            channels: 1,
            ts_mono_ns: 0,
            source: FrameSource::SystemMix,
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn drafts(r: &Rig) -> Vec<(u64, Option<String>, String)> {
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::SubtitleDraft(e)) => {
                Some((e.data.utt_id, e.data.raw.clone(), e.data.stage.clone()))
            }
            _ => None,
        })
        .collect()
}

fn finals(r: &Rig) -> Vec<u64> {
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::SubtitleFinal(e)) => Some(e.data.utt_id),
            _ => None,
        })
        .collect()
}

async fn start(r: &Rig) {
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r.mock.capture.is_active()).await,
        "开始旁听后采集应启动"
    );
    // 开始旁听 → actor 在阻塞线程里建引擎；给它一点时间装好再喂（真机上模型加载同理）。
    tokio::time::sleep(Duration::from_millis(300)).await;
}

/// 说话中先收到 draft（带原文、同一 id），句尾收到 final 同 id 替换；草稿不进翻译与历史。
#[tokio::test]
async fn e2e_wiring_draft_appears_while_speaking_and_final_replaces_the_same_line() {
    let r = rig_with(
        json!({"listen": {"draft_asr": "on"}}),
        FakeDraftFactory::new("DRAFTONLY words appear while still speaking"),
    )
    .await;
    start(&r).await;
    play(&r, 1_500, true).await; // 说话中：VAD 还没判句尾
    let mid = drafts(&r);
    let first = mid
        .iter()
        .find(|(_, raw, st)| {
            raw.as_deref().is_some_and(|t| t.starts_with("DRAFTONLY")) && st == "draft"
        })
        .unwrap_or_else(|| panic!("说话中应先收到带原文的 draft：{mid:?}"));
    assert!(finals(&r).is_empty(), "此时还没有定稿");
    let utt = first.0;
    play(&r, 1_200, false).await; // 句尾静音 → 切句 → 识别 → 翻译 → 定稿
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.translated.as_deref() == Some("Translated text")))
            .await,
        "应收到定稿"
    );
    assert_eq!(finals(&r), vec![utt], "定稿与草稿是同一 utt_id（同行替换）");
    let all = drafts(&r);
    // 句尾占位沿用草稿原文：第二条起同 id 的 draft 事件里，识别定稿前不出现 raw=None 的空占位。
    let for_utt: Vec<_> = all.iter().filter(|(u, _, _)| *u == utt).collect();
    assert!(
        for_utt
            .iter()
            .all(|(_, raw, st)| raw.is_some() || st != "draft"),
        "有草稿时不得把该行清成空占位：{for_utt:?}"
    );
    assert!(
        for_utt
            .iter()
            .any(|(_, raw, _)| raw.as_deref() == Some("Hello everyone this meeting starts now")),
        "识别定稿后同行覆盖为定稿原文"
    );
    // 草稿不进翻译
    let reqs = r.srv.received_requests().await.unwrap();
    assert!(!reqs.is_empty());
    for q in &reqs {
        let body = String::from_utf8_lossy(&q.body);
        assert!(!body.contains("DRAFTONLY"), "草稿文本不得进翻译请求");
    }
    // 草稿不进历史/落库
    let svc = r.root.state.services();
    assert!(wait_until(3, || !svc.store.lock().unwrap().list_usage().is_empty()).await);
    // 记录/导出取**慢档定稿**，不是屏上草稿（卡 14 快/慢分层）：同句草稿与定稿文本不同，记录必须等于定稿。
    let sid = r.root.state.snapshot().session_id.unwrap();
    let rows = svc
        .store
        .lock()
        .unwrap()
        .list_utterances(i64::try_from(sid).unwrap());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].raw, "Hello everyone this meeting starts now");
    assert!(!rows[0].raw.contains("DRAFTONLY"), "记录不得来自草稿");
    r.shutdown();
}

/// 关闭（`listen.draft_asr=off`）/ 流式模型缺失：没有任何带原文的“说话中”草稿；定稿照常。
#[tokio::test]
async fn e2e_wiring_draft_off_or_model_missing_means_no_draft_but_final_still_works() {
    for (patch, missing) in [
        (json!({"listen": {"draft_asr": "off"}}), false),
        (json!({"listen": {"draft_asr": "on"}}), true),
    ] {
        let mut f = FakeDraftFactory::new("DRAFTONLY should never show");
        f.fail = missing;
        let r = rig_with(patch, f).await;
        start(&r).await;
        play(&r, 1_500, true).await;
        let mid = drafts(&r);
        assert!(
            mid.iter()
                .all(|(_, raw, _)| raw.as_deref().is_none_or(|t| !t.starts_with("DRAFTONLY"))),
            "不得有草稿原文（missing={missing}）：{mid:?}"
        );
        play(&r, 1_200, false).await;
        assert!(
            r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.translated.as_deref() == Some("Translated text")))
                .await,
            "定稿照常（missing={missing}）"
        );
        r.shutdown();
    }
}

/// `auto` 按识别档位：默认硬件（16GB Apple = A 档）开；手动覆盖 C 档则关（`perf.tier_override`）。
#[tokio::test]
async fn e2e_wiring_draft_auto_follows_tier() {
    let on = rig_with(
        json!({"listen": {"draft_asr": "auto"}}),
        FakeDraftFactory::new("DRAFTONLY auto on"),
    )
    .await;
    start(&on).await;
    play(&on, 1_500, true).await;
    assert!(
        drafts(&on)
            .iter()
            .any(|(_, raw, _)| raw.as_deref().is_some_and(|t| t.starts_with("DRAFTONLY"))),
        "A 档 auto 应开草稿"
    );
    on.shutdown();

    let off = rig_with(
        json!({"listen": {"draft_asr": "auto"}, "perf": {"tier_override": "C"}}),
        FakeDraftFactory::new("DRAFTONLY auto off"),
    )
    .await;
    start(&off).await;
    play(&off, 1_500, true).await;
    assert!(
        drafts(&off).iter().all(|(_, raw, _)| raw.is_none()),
        "C 档 auto 应关草稿：{:?}",
        drafts(&off)
    );
    off.shutdown();
}

/// 提前切句（`listen.early_split`）：长讲时草稿出现句末终止符 → 不等句尾静音就先切出第一句并定稿，余段继续出草稿。
#[tokio::test]
async fn e2e_wiring_early_split_cuts_a_long_utterance_at_the_draft_terminator() {
    // 中文长句（≥24 字）才进入长草稿自切（Cicada `long`）；终止符在段首 1.2s（须 > 段首+1.0）。
    let mut f = FakeDraftFactory::new("我们今天下午在会议室讨论预算，然后决定下一步怎么做。好的");
    f.terminator = Some((12, 1.2));
    let r = rig_with(
        // max_speech_s=5 → “max_speech-5s”=0：说话一开始就允许提前切（真实默认 15s 要说 10 秒才允许）
        json!({"listen": {"draft_asr": "on", "early_split": true, "vad": {"max_speech_s": 5}}}),
        f,
    )
    .await;
    start(&r).await;
    play(&r, 2_800, true).await; // 全程不停顿：没有句尾静音，第一句定稿只可能来自提前切
    assert!(
        wait_until(5, || !finals(&r).is_empty()).await,
        "不等句尾就应切出第一句并定稿：{:?}",
        drafts(&r)
    );
    let first = finals(&r)[0];
    // 余段继续出草稿：出现比第一句更大的 utt_id 的草稿
    assert!(
        wait_until(3, || drafts(&r)
            .iter()
            .any(|(u, raw, _)| *u > first && raw.is_some()))
        .await,
        "切句后余段应继续出草稿：{:?}",
        drafts(&r)
    );
    r.shutdown();
}

/// 关掉 `listen.early_split` 后同样的长讲不会在句内切（只有强切/句尾）。
#[tokio::test]
async fn e2e_wiring_early_split_off_does_not_cut_inside_speech() {
    // 中文长句（≥24 字）才进入长草稿自切（Cicada `long`）；终止符在段首 1.2s（须 > 段首+1.0）。
    let mut f = FakeDraftFactory::new("我们今天下午在会议室讨论预算，然后决定下一步怎么做。好的");
    f.terminator = Some((12, 1.2));
    let r = rig_with(
        json!({"listen": {"draft_asr": "on", "early_split": false, "vad": {"max_speech_s": 15}}}),
        f,
    )
    .await;
    start(&r).await;
    play(&r, 2_800, true).await;
    assert!(
        finals(&r).is_empty(),
        "关闭提前切后句内不得出定稿：{:?}",
        finals(&r)
    );
    r.shutdown();
}

/// 卡 20：超过最长时长仍无静音 → 强制切分（有草稿文本时取词边界），不停顿也能出定稿。
#[tokio::test]
async fn e2e_wiring_max_speech_forces_a_cut_without_any_silence() {
    // 16 字（<24 不触发常规长草稿切），词边界落点含 12 字处；max_speech_s=5（schema 下限）到上限强切。
    let r = rig_with(
        json!({"listen": {"draft_asr": "on", "early_split": true, "vad": {"max_speech_s": 5}}}),
        FakeDraftFactory::new("我们今天下午在会议室讨论预算安排"),
    )
    .await;
    start(&r).await;
    play(&r, 5_600, true).await; // 全程不停顿：没有句尾静音
    assert!(
        wait_until(5, || !finals(&r).is_empty()).await,
        "到最长时长且无静音也应强制切出定稿：drafts={:?} finals={:?}",
        drafts(&r),
        finals(&r)
    );
    r.shutdown();
}

// ───────────── 发言识别预加载（A/B 档后台预加载，C 档保持懒加载） ─────────────

struct CountingAsr(Arc<std::sync::atomic::AtomicU32>);
struct NullAsr;
impl ptt_app::listen::ports::ListenAsr for NullAsr {
    fn transcribe(
        &mut self,
        _: &[f32],
        _: u32,
    ) -> Result<ptt_app::listen::ports::AsrOut, ptt_asr::AsrError> {
        Ok(ptt_app::listen::ports::AsrOut {
            text: String::new(),
            lang: None,
        })
    }
}
impl ptt_app::listen::ports::AsrFactory for CountingAsr {
    fn create(&self) -> Result<Box<dyn ptt_app::listen::ports::ListenAsr>, ptt_asr::AsrError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Box::new(NullAsr))
    }
}

/// 应用启动后台预加载发言识别：A 档装配完成后无需任何发言，识别引擎就被创建；C 档保持首次使用才加载（0 次）。
#[tokio::test]
async fn e2e_wiring_speak_asr_preloads_on_a_and_b_tiers_but_not_c() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let n = Arc::new(AtomicU32::new(0));
    let r = rig(Opts {
        asr: Some(Arc::new(CountingAsr(Arc::clone(&n)))),
        ..Opts::default() // 缺省硬件 = 16GB Apple = A 档
    })
    .await;
    assert!(
        wait_until(5, || n.load(Ordering::SeqCst) >= 1).await,
        "A 档装配完成后应后台预加载发言识别"
    );
    r.shutdown();

    let n2 = Arc::new(AtomicU32::new(0));
    let c = rig(Opts {
        asr: Some(Arc::new(CountingAsr(Arc::clone(&n2)))),
        hardware: hw(ptt_capability::Chip::Intel, 32),
        ..Opts::default()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(n2.load(Ordering::SeqCst), 0, "C 档保持懒加载，不预加载");
    c.shutdown();
}

// ───────────── N-1075 采集广播丢帧后提前切句不能永久失效 ─────────────

/// 一次性塞 `n` 个 100ms 帧、中途不让出：广播缓冲只有 64 帧，超出的会丢并让 actor 收到 `Lagged`。
async fn burst(r: &Rig, n: usize, tone: bool) {
    for i in 0..n {
        let samples: Vec<f32> = (0..1_600)
            .map(|k| {
                if tone {
                    0.3 * (2.0 * std::f32::consts::PI * 220.0 * (i * 1_600 + k) as f32 / 16_000.0)
                        .sin()
                } else {
                    0.0
                }
            })
            .collect();
        r.mock.capture.push_frame(AudioFrame {
            samples: Arc::from(samples),
            sample_rate: 16_000,
            channels: 1,
            ts_mono_ns: 0,
            source: FrameSource::SystemMix,
        });
    }
    // 让 actor 把这批帧与丢帧通知都消费完。
    for _ in 0..80 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
}

/// “能真失败”：`pushed` 是 actor 侧时间线，`try_early_split` 用它算句长；丢帧补位只推进 Segmenter 内部
/// `pos` 时两边永久错位 → 句长少算丢帧量（最多 5s），默认阈值 10s 永远到不了，提前切句等于被禁用。
#[tokio::test]
async fn e2e_wiring_early_split_still_cuts_after_broadcast_lag() {
    // 中文长句（≥24 字）才进入长草稿自切（Cicada `long`）；终止符在段首 1.2s（须 > 段首+1.0）。
    let mut f = FakeDraftFactory::new("我们今天下午在会议室讨论预算，然后决定下一步怎么做。好的");
    f.terminator = Some((12, 1.2));
    let r = rig_with(
        // 提前切阈值 = max_speech_s-5s = 3s；喂 5s 有声即应切。丢帧量漏算时句长少 5s → 只能等 8s
        // 的 `max_speech_s` 强切，而本用例在丢帧后只再喂 6.4s，定稿出不来（红）。
        json!({"listen": {"draft_asr": "on", "early_split": true, "vad": {"max_speech_s": 8}}}),
        f,
    )
    .await;
    start(&r).await;
    // 先正常喂 1s 让 actor 装好接收端并进入说话。
    play(&r, 1_000, true).await;
    // 114 帧 × 100ms、不 yield：丢 50 帧（≈5s，正好到补位上限），actor 收到 `Lagged(50)`。
    burst(&r, 114, true).await;
    // 5s 静音补位会让在说的那句收尾（第 1 条定稿）。
    assert!(
        wait_until(3, || !finals(&r).is_empty()).await,
        "丢帧补位的静音应把在说的句子收尾"
    );
    // 丢帧补位的静音那句 + 丢帧后提前切出的那句：直接等第二条定稿本身，
    // 不用“先取一次长度当基线”的间接信号（两条定稿可能在同一轮询间隔内先后到达）。
    assert!(
        wait_until(5, || finals(&r).len() >= 2).await,
        "丢帧后提前切句仍应生效（句长漏算丢帧量会永久禁用）：drafts={:?} finals={:?}",
        drafts(&r),
        finals(&r)
    );
    r.shutdown();
}
