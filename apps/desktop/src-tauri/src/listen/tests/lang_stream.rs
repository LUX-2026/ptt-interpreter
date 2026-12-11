//! 旁听：逐句判语种（V2-15，`lang.per_sentence`）与译文流式（N-741，`subtitle.trans_stream`）。

use super::*;
use crate::listen::ports::DraftStage;
use ptt_translate::fake::{FakeStreamTranslator, StreamPlan};

fn per_sentence_opts(texts: &[&'static str], tr: Vec<Step>) -> RigOpts {
    let mut o = RigOpts::new(Box::new(script(texts)), tr);
    o.config_patch = Some(serde_json::json!({
        "lang": {"per_sentence": true, "peer": "en", "mine": "zh"},
        "subtitle": {"trans_stream": false}
    }));
    o
}

/// 对方（英文会议）说了一句中文：已是我的语言，不调翻译，原文直接作译文并定稿。
#[tokio::test]
async fn peer_sentence_in_my_language_is_not_translated() {
    let rig = Rig::new(per_sentence_opts(
        &["好的，我们下周再讨论这个方案"],
        vec![Step::ok("SHOULD NOT BE USED")],
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    let f = &rig.sink.finals()[0];
    assert_eq!(f.raw, Secret("好的，我们下周再讨论这个方案".into()));
    assert_eq!(
        f.translated,
        Some(Secret("好的，我们下周再讨论这个方案".into()))
    );
    assert!(f.same_lang, "GC-3：同语言标记随定稿给出，界面据此只上原文");
    assert_eq!(rig.tr.calls(), 0, "没有调用翻译");
}

/// 英文句、中英混说句照常翻译。
#[tokio::test]
async fn english_and_mixed_sentences_are_still_translated() {
    let rig = Rig::new(per_sentence_opts(
        &[
            "Let's discuss the plan next week",
            "我们把这个 service 部署到 Kubernetes 集群上然后看一下 latency",
        ],
        vec![Step::ok("我们下周讨论计划"), Step::ok("译文2")],
    ));
    rig.start_session().await;
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 2).await);
    assert_eq!(rig.tr.calls(), 2);
    assert_eq!(
        rig.sink.finals()[0].translated,
        Some(Secret("我们下周讨论计划".into()))
    );
    assert!(!rig.sink.finals()[0].same_lang, "非同语言照常翻译");
}

/// 关闭 per_sentence（默认）：中文句也照常送翻译（回归）。
#[tokio::test]
async fn per_sentence_off_translates_everything_as_before() {
    let mut o = RigOpts::new(
        Box::new(script(&["好的，我们下周再讨论这个方案"])),
        vec![Step::ok("OK, let's talk next week")],
    );
    o.config_patch = Some(serde_json::json!({"subtitle": {"trans_stream": false}}));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    assert_eq!(rig.tr.calls(), 1);
}

/// N-741：旁听译文流式——增量以 `Stable` 草稿（追加）逐段上屏，定稿带完整译文。
#[tokio::test]
async fn translation_streams_into_the_subtitle_row_before_final() {
    let tr = Arc::new(FakeStreamTranslator::new(
        vec![StreamPlan::ok(&[(5, "你好，"), (5, "世界")], "你好，世界")],
        vec![],
    ));
    let mut o = RigOpts::new(Box::new(script(&["hello world everyone"])), vec![]);
    o.translator = Some(tr.clone());
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    let deltas: Vec<String> = rig
        .sink
        .drafts()
        .iter()
        .filter(|d| d.stage == DraftStage::Stable)
        .filter_map(|d| d.translated.as_ref().map(|t| t.0.clone()))
        .collect();
    assert_eq!(deltas, vec!["你好，".to_string(), "世界".to_string()]);
    assert_eq!(
        rig.sink.finals()[0].translated,
        Some(Secret("你好，世界".into()))
    );
    assert_eq!(tr.stream_calls(), 1);
    assert_eq!(tr.plain_calls(), 0);
}

/// `subtitle.trans_stream=false`：走原来的非流式，不发增量。
#[tokio::test]
async fn trans_stream_off_uses_plain_translate_without_deltas() {
    let mut o = RigOpts::new(
        Box::new(script(&["hello world everyone"])),
        vec![Step::ok("你好世界")],
    );
    o.config_patch = Some(serde_json::json!({"subtitle": {"trans_stream": false}}));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    assert!(rig
        .sink
        .drafts()
        .iter()
        .all(|d| d.stage != DraftStage::Stable));
    assert_eq!(rig.tr.calls(), 1);
}

/// 流式中途出错（不可重试）：已上屏的半截译文作废（空串草稿），定稿只有原文，等后台补译。
#[tokio::test]
async fn failed_stream_clears_the_partial_translation() {
    let tr = Arc::new(FakeStreamTranslator::new(
        vec![StreamPlan::fail_after(
            &[(5, "半截")],
            TranslateError::new(TrKind::Auth),
        )],
        vec![],
    ));
    let mut o = RigOpts::new(Box::new(script(&["hello world everyone"])), vec![]);
    o.translator = Some(tr);
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    let ds = rig.sink.drafts();
    let shown = ds
        .iter()
        .position(|d| d.stage == DraftStage::Stable)
        .expect("半截译文先上屏过");
    let cleared = ds
        .iter()
        .rposition(|d| d.stage == DraftStage::Draft && d.translated == Some(Secret(String::new())))
        .expect("随后被清空");
    assert!(cleared > shown, "先上屏、后清空");
    assert!(
        rig.sink.finals()[0].translated.is_none(),
        "译文待补：只出原文"
    );
}

/// 按脚本同时给文本与**引擎内置语种标签**（09c）；标签原样返回，转换交给 `AsrAdapter`/下游。
struct LabeledEngine {
    next: usize,
    script: Vec<(&'static str, Option<&'static str>)>,
    calls: Arc<AtomicUsize>,
}

impl ptt_asr::AsrEngine for LabeledEngine {
    fn transcribe(&mut self, samples: &[f32], sr: u32) -> Result<String, ptt_asr::AsrError> {
        Ok(self.transcribe_labeled(samples, sr)?.text)
    }
    fn transcribe_labeled(
        &mut self,
        _: &[f32],
        _: u32,
    ) -> Result<ptt_asr::Transcription, ptt_asr::AsrError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let (text, lang) = self.script.get(self.next).copied().unwrap_or(("", None));
        self.next += 1;
        Ok(ptt_asr::Transcription {
            text: text.to_string(),
            lang: lang.map(str::to_string),
        })
    }
}

/// 09c（装配级）：短句文本判定给不出结论（`OK` → `Unsure` → 照常翻译），但引擎标签说中文（= 我的语言）
/// → 直接原样定稿、不调翻译。若标签被丢掉（恒 `None`），本用例必红。
#[tokio::test]
async fn engine_label_decides_a_short_sentence_without_text_evidence() {
    let calls = Arc::new(AtomicUsize::new(0));
    let engine = LabeledEngine {
        next: 0,
        script: vec![("OK", Some("<|zh|>"))],
        calls: Arc::clone(&calls),
    };
    let mut o = RigOpts::new(
        Box::new(OnceAsrFactory::new(Box::new(AsrAdapter(engine)))),
        vec![Step::ok("SHOULD NOT BE USED")],
    );
    o.config_patch = Some(serde_json::json!({
        "lang": {"per_sentence": true, "peer": "en", "mine": "zh"},
        "subtitle": {"trans_stream": false}
    }));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "识别走的是同一次 transcribe"
    );
    let f = &rig.sink.finals()[0];
    assert_eq!(f.raw, Secret("OK".into()));
    assert_eq!(f.translated, Some(Secret("OK".into())));
    assert!(f.same_lang, "标签说中文 = 我的语言");
    assert_eq!(rig.tr.calls(), 0, "没有调用翻译");
}
