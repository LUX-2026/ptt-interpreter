//! 翻译前等标注 ≤200ms（AC-03 major b）：标注在窗口内到达 → 提示词带说话人；
//! 超时 → 按无标签发起、定稿先出，标签晚到只补 patch，不重新翻译。真实 actor + 状态机 + mock 平台。

use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use ptt_translate::fake::FakeTranslator;
use ptt_translate::{BoxFuture, TranslateError, TranslateRequest, TranslateResponse, Translator};

use crate::listen::fakes::{ok_steps, tone_stream, wait_until, OnceAsrFactory, Rig, RigOpts};
use crate::listen::ports::{PatchField, Secret, SpeakerTagger};

/// 放行式标注：`tag` 先通知测试「已开始」，再阻塞到测试放行（最多 10s，防止用例失败时卡死）。
struct GatedTagger {
    label: &'static str,
    started: mpsc::Sender<()>,
    go: Mutex<mpsc::Receiver<()>>,
}

impl SpeakerTagger for GatedTagger {
    fn tag(&self, _: u64, _: &[f32]) -> Option<String> {
        let _ = self.started.send(());
        let _ = self
            .go
            .lock()
            .map(|g| g.recv_timeout(Duration::from_secs(10)));
        Some(self.label.to_string())
    }
}

/// 记账翻译：按调用顺序记下每个请求的 `speaker`，再交给假翻译。
struct RecordingTranslator {
    inner: Arc<FakeTranslator>,
    speakers: Mutex<Vec<Option<String>>>,
}

impl RecordingTranslator {
    fn new(inner: Arc<FakeTranslator>) -> Self {
        Self {
            inner,
            speakers: Mutex::new(Vec::new()),
        }
    }
    fn speakers(&self) -> Vec<Option<String>> {
        self.speakers.lock().map(|v| v.clone()).unwrap_or_default()
    }
}

impl Translator for RecordingTranslator {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        if let Ok(mut v) = self.speakers.lock() {
            v.push(req.speaker.clone());
        }
        let inner = Arc::clone(&self.inner);
        Box::pin(async move { inner.translate(req).await })
    }
}

struct Harness {
    rig: Rig,
    started: mpsc::Receiver<()>,
    go: mpsc::Sender<()>,
    rec: Arc<RecordingTranslator>,
}

fn harness() -> Harness {
    let (started_tx, started_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel();
    let tagger = Arc::new(GatedTagger {
        label: "spkA",
        started: started_tx,
        go: Mutex::new(go_rx),
    });
    let rec = Arc::new(RecordingTranslator::new(Arc::new(FakeTranslator::new(
        ok_steps(1),
    ))));
    let rig = Rig::new(RigOpts {
        tagger: Some(tagger),
        translator: Some(Arc::clone(&rec) as Arc<dyn Translator>),
        ..RigOpts::new(
            Box::new(OnceAsrFactory::scripted(vec![Ok(
                "Hello everyone this meeting starts now",
            )])),
            ok_steps(1),
        )
    });
    Harness {
        rig,
        started: started_rx,
        go: go_tx,
        rec,
    }
}

async fn start(h: &Harness) {
    h.rig.state.session_start().expect("session_start");
    h.rig.play(&tone_stream(1, 1000, 1000)).await;
    h.started
        .recv_timeout(Duration::from_secs(3))
        .expect("标注任务应已开始");
}

/// 标注在 200ms 窗口内到达：翻译等它，请求带说话人，定稿直接带标签、不再补 patch。
#[tokio::test]
async fn translation_waits_for_a_label_that_arrives_within_the_window() {
    let h = harness();
    start(&h).await;
    // 窗口内不放行：翻译不得先发起（旧实现会立刻发起、提示词里没有说话人）。
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        h.rec.speakers().is_empty(),
        "标注未到前翻译应让路；实际请求 {:?}",
        h.rec.speakers()
    );
    h.go.send(()).expect("放行标注");
    assert!(
        wait_until(5, || !h.rig.sink.finals().is_empty()).await,
        "标注放行后应出定稿；实际 {:?}",
        h.rig.sink.finals()
    );
    let f = &h.rig.sink.finals()[0];
    assert_eq!(f.speaker, "spkA", "定稿应带上等到的标签");
    assert_eq!(
        h.rec.speakers(),
        vec![Some("spkA".to_string())],
        "翻译请求应带说话人（提示词据此标注）"
    );
    assert!(
        h.rig.sink.patches().is_empty(),
        "标签已进定稿，不该再补 patch；实际 {:?}",
        h.rig.sink.patches()
    );
    h.rig.state.session_end();
}

/// 标注超过 200ms：按无标签发起、定稿先出；标签晚到只补 patch，不重新翻译、不回填提示词。
#[tokio::test]
async fn translation_proceeds_without_label_after_the_window() {
    let h = harness();
    start(&h).await;
    assert!(
        wait_until(5, || !h.rig.sink.finals().is_empty()).await,
        "超时后翻译照常发起并定稿；实际 {:?}",
        h.rig.sink.finals()
    );
    assert_eq!(h.rig.sink.finals()[0].speaker, "", "超时按无标签定稿");
    assert_eq!(
        h.rec.speakers(),
        vec![None],
        "超时后发起的翻译请求不带说话人"
    );
    h.go.send(()).expect("放行标注");
    assert!(
        wait_until(5, || h
            .rig
            .sink
            .patches()
            .iter()
            .any(|p| p.field == PatchField::Speaker))
        .await,
        "晚到的标签应发 speaker patch；实际 {:?}",
        h.rig.sink.patches()
    );
    assert_eq!(
        h.rig.sink.patches().last().unwrap().text,
        Secret("spkA".into())
    );
    assert_eq!(h.rec.speakers().len(), 1, "补标签不得重新翻译");
    assert_eq!(h.rig.sink.finals().len(), 1, "不得再出第二条定稿");
    h.rig.state.session_end();
}
