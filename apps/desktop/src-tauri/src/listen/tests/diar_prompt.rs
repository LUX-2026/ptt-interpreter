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
    h.rig.start_session().await;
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

// ───────────── 超时决定固定：排队期间到的标签不进提示词 ─────────────

/// 阻塞式标注：放行前所有调用都停在 `tag`，放行后一律给 `label`。
struct GateTagger {
    label: &'static str,
    gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

impl SpeakerTagger for GateTagger {
    fn tag(&self, _: u64, _: &[f32]) -> Option<String> {
        let (m, cv) = &*self.gate;
        let mut open = m.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*open {
            open = cv
                .wait(open)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        drop(open);
        Some(self.label.to_string())
    }
}

fn release_gate(gate: &Arc<(Mutex<bool>, std::sync::Condvar)>) {
    let (m, cv) = &**gate;
    *m.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    cv.notify_all();
}

/// 闸住的记账翻译：发起时先记下 `speaker`，再等名额放行后交给假翻译。
struct GatedRecorder {
    inner: Arc<FakeTranslator>,
    speakers: Mutex<Vec<Option<String>>>,
    permits: tokio::sync::Semaphore,
}

impl GatedRecorder {
    fn new(inner: Arc<FakeTranslator>) -> Self {
        Self {
            inner,
            speakers: Mutex::new(Vec::new()),
            permits: tokio::sync::Semaphore::new(0),
        }
    }
    fn speakers(&self) -> Vec<Option<String>> {
        self.speakers.lock().map(|v| v.clone()).unwrap_or_default()
    }
    fn release_all(&self) {
        self.permits.add_permits(8);
    }
}

impl Translator for GatedRecorder {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        if let Ok(mut v) = self.speakers.lock() {
            v.push(req.speaker.clone());
        }
        Box::pin(async move {
            let _permit = self
                .permits
                .acquire()
                .await
                .map_err(|_| TranslateError::new(ptt_translate::TrKind::Timeout))?;
            self.inner.translate(req).await
        })
    }
}

/// spec 08b：等标注超时后「提示词与译文不回头补」。即使这句因名额不足排队、
/// 标签在排队期间才到，发起时也必须按无标签的提示词——标签只上屏/补 patch。
#[tokio::test]
async fn label_arriving_after_timeout_never_reaches_the_prompt() {
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let rec = Arc::new(GatedRecorder::new(Arc::new(FakeTranslator::new(ok_steps(
        3,
    )))));
    let mut o = RigOpts::new(
        Box::new(OnceAsrFactory::scripted(vec![
            Ok("aa aa aa"),
            Ok("bb bb bb"),
            Ok("cc cc cc"),
        ])),
        vec![],
    );
    o.tagger = Some(Arc::new(GateTagger {
        label: "spkA",
        gate: Arc::clone(&gate),
    }));
    o.translator = Some(Arc::clone(&rec) as Arc<dyn Translator>);
    o.config_patch = Some(serde_json::json!({
        "pipeline": {"translate_queue_max": 2},
        "subtitle": {"trans_stream": false}
    }));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(3, 600, 1_000)).await;

    // 三句都在等标注；200ms 后超时，前两句占满名额，第三句排队等名额。
    assert!(
        wait_until(3, || rec.speakers().len() == 2).await,
        "超时后前两句应先发起（第三句被名额挡住）：{:?}",
        rec.speakers()
    );
    assert!(
        rec.speakers().iter().all(Option::is_none),
        "超时发起时都还没有标签：{:?}",
        rec.speakers()
    );
    // 标签在第三句排队期间到达。
    release_gate(&gate);
    tokio::time::sleep(Duration::from_millis(300)).await;
    rec.release_all();
    assert!(
        wait_until(5, || rec.speakers().len() == 3).await,
        "排队的第三句应补发起：{:?}",
        rec.speakers()
    );
    assert!(
        rec.speakers().iter().all(Option::is_none),
        "提示词不得回头带上超时后才到的标签：{:?}",
        rec.speakers()
    );
    assert!(
        wait_until(5, || rig.sink.finals().len() == 3).await,
        "三句都应定稿：{:?}",
        rig.sink.finals()
    );
    rig.state.session_end();
}
