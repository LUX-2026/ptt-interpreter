//! 组合根装配测试·逐句判语种（V2-15/G38）与发言增量识别：配置 → 真实 `compose()`（`speak_cfg_of`/`SpeakPipeline`/调参）→ 发言 actor。
//! 夹具见 common/mod.rs。LLM 是本地假接口（wiremock），识别引擎按需替身。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::{Arc, Mutex};

use ptt_app::listen::fakes::wait_until;
use ptt_app::listen::ports::{AsrFactory, AsrOut, AsrRole, ListenAsr};
use serde_json::json;

/// 打到假翻译接口、且请求体里带了 `needle` 的次数（排除预热等不含用户文本的请求）。
async fn llm_calls_with(r: &Rig, needle: &str) -> usize {
    r.srv
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|q| String::from_utf8_lossy(&q.body).contains(needle))
        .count()
}

/// `lang.per_sentence=true`：用户直接说了目标语言（英文）→ 不调翻译，原文就是译文；确认窗不再报“语种设反”。
#[tokio::test]
async fn e2e_wiring_per_sentence_sends_target_language_as_is() {
    let r = rig(Opts {
        asr_text: "Let's start the meeting now everyone",
        asr_lang: "en",
        patch: json!({"lang": {"per_sentence": true}, "speak": {"confirm": true}}),
        ..Opts::default()
    })
    .await;
    r.hold_and_speak(600).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "应出现确认窗"
    );
    let cr = r.confirm_requests().remove(0);
    assert_eq!(cr.data.translated, cr.data.raw, "原文即译文");
    assert_eq!(cr.data.forced, None, "按句判方向后不报“语种设反”");
    assert_eq!(
        llm_calls_with(&r, "meeting now everyone").await,
        0,
        "没有把这句话发给翻译接口"
    );
}

/// 对照：默认（`lang.per_sentence=false`）英文句照旧送翻译并强制确认“语种设反”。
#[tokio::test]
async fn e2e_wiring_per_sentence_off_keeps_old_behaviour() {
    let r = rig(Opts {
        asr_text: "Let's start the meeting now everyone",
        asr_lang: "en",
        ..Opts::default()
    })
    .await;
    r.hold_and_speak(600).await;
    assert!(wait_until(8, || !r.confirm_requests().is_empty()).await);
    let cr = r.confirm_requests().remove(0);
    assert_eq!(cr.data.forced.as_deref(), Some("lang_mismatch"));
    assert_eq!(llm_calls_with(&r, "meeting now everyone").await, 1);
}

/// 09c：引擎内置标签压过文字判定（装配级）。识别文本是中文、标签说英文（= 目标语言）→ 原样发出、不调翻译。
/// 若标签被丢掉（恒 `None`），文字判定会说中文 → 照常翻译，本用例必红。
#[tokio::test]
async fn e2e_wiring_asr_label_decides_the_direction_over_the_text() {
    let r = rig(Opts {
        asr_text: "好的我们下周再讨论这个方案",
        asr_lang: "<|en|>",
        patch: json!({"lang": {"per_sentence": true, "mine": "zh", "peer": "en"}, "speak": {"confirm": true}}),
        ..Opts::default()
    })
    .await;
    r.hold_and_speak(600).await;
    assert!(wait_until(8, || !r.confirm_requests().is_empty()).await);
    let cr = r.confirm_requests().remove(0);
    assert_eq!(cr.data.translated, cr.data.raw, "标签说英文 → 原文即译文");
    assert_eq!(
        llm_calls_with(&r, "下周再讨论").await,
        0,
        "没有把这句话发给翻译接口"
    );
}

/// 09c：`<|zh/en|>` 只说明“混说”，不定主导（装配级）。mine=en、peer=zh、中文为主 → 必须翻译；
/// 若把混说标签当成单一语种（`Pure(Zh)` = 目标语言）就会误判成原样发出，本用例必红。
#[tokio::test]
async fn e2e_wiring_mixed_label_still_gets_translated() {
    let r = rig(Opts {
        asr_text: "我们把这个 service 部署到 Kubernetes 集群上然后看一下 latency",
        asr_lang: "<|zh/en|>",
        patch: json!({"lang": {"per_sentence": true, "mine": "en", "peer": "zh"}, "speak": {"confirm": true}}),
        ..Opts::default()
    })
    .await;
    r.hold_and_speak(600).await;
    assert!(wait_until(8, || !r.confirm_requests().is_empty()).await);
    let cr = r.confirm_requests().remove(0);
    assert_eq!(
        llm_calls_with(&r, "部署到 Kubernetes").await,
        1,
        "混说句照常翻译"
    );
    assert_ne!(cr.data.translated, cr.data.raw, "原文不是译文");
}

/// 记录每次送识别的 PCM 长度；文本按“第几次调用”给。
struct LenLog {
    lens: Arc<Mutex<Vec<usize>>>,
}

struct LenEngine {
    lens: Arc<Mutex<Vec<usize>>>,
}

impl ListenAsr for LenEngine {
    fn transcribe(&mut self, pcm: &[f32], _: u32) -> Result<AsrOut, ptt_asr::AsrError> {
        let mut l = self.lens.lock().unwrap();
        l.push(pcm.len());
        let text = match l.len() {
            1 => "我觉得这个方案可以。",
            _ => "我们下周再讨论。",
        };
        Ok(AsrOut {
            text: text.into(),
            lang: None,
        })
    }
}

impl AsrFactory for LenLog {
    fn create(&self) -> Result<Box<dyn ListenAsr>, ptt_asr::AsrError> {
        Ok(Box::new(LenEngine {
            lens: Arc::clone(&self.lens),
        }))
    }
    fn create_for(&self, role: AsrRole) -> Result<Box<dyn ListenAsr>, ptt_asr::AsrError> {
        // 允许丢弃：仅为消除未使用参数/绑定告警
        let _ = role;
        self.create()
    }
}

/// `speak.incremental_asr=on`：说话—停顿—说话的录音在按住期间就把前半段送去识别，松键后只识别尾段；
/// 合并后的整句原文进翻译与确认窗。（经真实 `compose()`：配置 → `SpeakPipeline` → 发言 actor → 真实 `LazyCutter` 的停顿切分。）
#[tokio::test]
async fn e2e_wiring_incremental_asr_splits_at_the_pause_and_merges() {
    let lens = Arc::new(Mutex::new(Vec::new()));
    let r = rig(Opts {
        asr: Some(Arc::new(LenLog {
            lens: Arc::clone(&lens),
        })),
        patch: json!({"speak": {"incremental_asr": "on", "confirm": true}}),
        ..Opts::default()
    })
    .await;
    // 3 s 说话 + 1 s 停顿 + 1.5 s 说话（每 100ms 一帧）
    let mut levels = vec![0.3_f32; 30];
    levels.extend(vec![0.0; 10]);
    levels.extend(vec![0.3; 15]);
    r.hold_with_levels(&levels).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "应出现确认窗"
    );
    let cr = r.confirm_requests().remove(0);
    assert_eq!(
        cr.data.raw, "我觉得这个方案可以。我们下周再讨论。",
        "两段按序合并"
    );
    let l = lens.lock().unwrap().clone();
    assert_eq!(
        l.len(),
        2,
        "前半段 + 尾段各识别一次（没有再整句识别）：{l:?}"
    );
    let total = levels.len() * 1_600;
    assert!(
        l.iter().all(|n| *n < total * 9 / 10),
        "没有一次是整段录音：{l:?} / {total}"
    );
}

/// `speak.incremental_asr=off`：同样的录音整句识别一次（原行为）。
#[tokio::test]
async fn e2e_wiring_incremental_asr_off_recognises_the_whole_recording() {
    let lens = Arc::new(Mutex::new(Vec::new()));
    let r = rig(Opts {
        asr: Some(Arc::new(LenLog {
            lens: Arc::clone(&lens),
        })),
        patch: json!({"speak": {"incremental_asr": "off", "confirm": true}}),
        ..Opts::default()
    })
    .await;
    let mut levels = vec![0.3_f32; 30];
    levels.extend(vec![0.0; 10]);
    levels.extend(vec![0.3; 15]);
    r.hold_with_levels(&levels).await;
    assert!(wait_until(8, || !r.confirm_requests().is_empty()).await);
    assert_eq!(lens.lock().unwrap().len(), 1, "整句识别一次");
}

/// `auto`（默认）按档位：16GB Apple 芯片 = A 档 → 开；Intel = C 档 → 关（经调参 `Tune::incremental_asr`，`SpeakPipeline::retune`）。
#[tokio::test]
async fn e2e_wiring_incremental_asr_auto_follows_the_tier() {
    let run = |hardware| async move {
        let lens = Arc::new(Mutex::new(Vec::new()));
        let r = rig(Opts {
            asr: Some(Arc::new(LenLog {
                lens: Arc::clone(&lens),
            })),
            hardware,
            patch: json!({"speak": {"confirm": true}}),
            ..Opts::default()
        })
        .await;
        let mut levels = vec![0.3_f32; 30];
        levels.extend(vec![0.0; 10]);
        levels.extend(vec![0.3; 15]);
        r.hold_with_levels(&levels).await;
        assert!(wait_until(8, || !r.confirm_requests().is_empty()).await);
        let n = lens.lock().unwrap().len();
        n
    };
    assert_eq!(
        run(hw(ptt_capability::Chip::AppleSilicon, 16)).await,
        2,
        "A 档：增量"
    );
    assert_eq!(
        run(hw(ptt_capability::Chip::Intel, 8)).await,
        1,
        "C 档：整句"
    );
}
