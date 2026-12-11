//! 翻译前等标注 ≤200ms（AC-03 major b）：标注在窗口内到达 → 提示词带说话人；
//! 超时 → 按无标签发起、定稿先出，标签晚到只补 patch，不重新翻译。真实 actor + 状态机 + mock 平台。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use ptt_asr::AsrError;
use ptt_translate::fake::FakeTranslator;
use ptt_translate::{BoxFuture, TranslateError, TranslateRequest, TranslateResponse, Translator};

use crate::listen::fakes::{ok_steps, tone_stream, wait_until, OnceAsrFactory, Rig, RigOpts};
use crate::listen::ports::{AsrOut, DraftStage, ListenAsr, PatchField, Secret, SpeakerTagger};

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

// ───────────── 识别尝试代际：重识别重置快照 / 旧定时器作废（#128、#129） ─────────────

type Gate = (Mutex<bool>, Condvar);

fn new_gate() -> Arc<Gate> {
    Arc::new((Mutex::new(false), Condvar::new()))
}

/// 等闸门放行（最多 10s，防用例失败时阻塞线程永久卡住）。
fn wait_gate(g: &Arc<Gate>) {
    let (m, cv) = &**g;
    let mut open = m.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !*open {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let (guard, _) = cv
            .wait_timeout(open, left)
            .unwrap_or_else(|e| e.into_inner());
        open = guard;
    }
}

/// 标注动作：立刻给结果，或先阻塞到闸门放行再给结果。
enum TagAction {
    Now(Option<&'static str>),
    Blocked(Option<&'static str>, Arc<Gate>),
}

/// 按「第几个不同句（按首次标注顺序）+ 该句第几次标注」脚本化的标注器。
struct ScriptTagger {
    order: Mutex<Vec<u64>>,
    calls: Mutex<HashMap<u64, u32>>,
    plan: Box<dyn Fn(usize, u32) -> TagAction + Send + Sync>,
}

impl ScriptTagger {
    fn new(plan: impl Fn(usize, u32) -> TagAction + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            order: Mutex::new(Vec::new()),
            calls: Mutex::new(HashMap::new()),
            plan: Box::new(plan),
        })
    }
}

impl SpeakerTagger for ScriptTagger {
    fn tag(&self, utt: u64, _: &[f32]) -> Option<String> {
        let (rank, nth) = {
            let mut order = self
                .order
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let rank = match order.iter().position(|x| *x == utt) {
                Some(i) => i,
                None => {
                    order.push(utt);
                    order.len() - 1
                }
            };
            let mut calls = self
                .calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let nth = calls.entry(utt).or_insert(0);
            let n = *nth;
            *nth += 1;
            (rank, n)
        };
        match (self.plan)(rank, nth) {
            TagAction::Now(label) => label.map(str::to_string),
            TagAction::Blocked(label, gate) => {
                wait_gate(&gate);
                label.map(str::to_string)
            }
        }
    }
}

/// 脚本化识别：按调用顺序返回文本；`block_at` 指定的那次调用阻塞到放行，`fail_at` 指定的
/// 那次调用返回错误；每次调用完成记录时刻。
struct ScriptedAsr {
    texts: Mutex<VecDeque<&'static str>>,
    calls: AtomicU32,
    block_at: Option<u32>,
    fail_at: Option<u32>,
    entered: AtomicBool,
    go: Arc<Gate>,
    done: Mutex<Vec<Instant>>,
}

impl ScriptedAsr {
    fn new(texts: Vec<&'static str>, block_at: Option<u32>) -> Arc<Self> {
        Self::with_fail(texts, block_at, None)
    }
    fn with_fail(
        texts: Vec<&'static str>,
        block_at: Option<u32>,
        fail_at: Option<u32>,
    ) -> Arc<Self> {
        Arc::new(Self {
            texts: Mutex::new(texts.into()),
            calls: AtomicU32::new(0),
            block_at,
            fail_at,
            entered: AtomicBool::new(false),
            go: new_gate(),
            done: Mutex::new(Vec::new()),
        })
    }
    fn entered(&self) -> bool {
        self.entered.load(Ordering::SeqCst)
    }
    fn done(&self) -> Vec<Instant> {
        self.done.lock().map(|v| v.clone()).unwrap_or_default()
    }
    fn release(&self) {
        release_gate(&self.go);
    }
    fn transcribe_inner(&self) -> Result<AsrOut, AsrError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        if Some(n) == self.block_at {
            self.entered.store(true, Ordering::SeqCst);
            wait_gate(&self.go);
        }
        if Some(n) == self.fail_at {
            if let Ok(mut d) = self.done.lock() {
                d.push(Instant::now());
            }
            return Err(AsrError::Engine("scripted failure".into()));
        }
        let text = self
            .texts
            .lock()
            .map(|mut q| q.pop_front())
            .unwrap_or(None)
            .unwrap_or("");
        if let Ok(mut d) = self.done.lock() {
            d.push(Instant::now());
        }
        Ok(AsrOut {
            text: text.to_string(),
            lang: None,
        })
    }
}

/// 把 `Arc<ScriptedAsr>` 交给工厂，用例仍能观察调用与放行。
struct AsrHandle(Arc<ScriptedAsr>);

impl ListenAsr for AsrHandle {
    fn transcribe(&mut self, _: &[f32], _: u32) -> Result<AsrOut, AsrError> {
        self.0.transcribe_inner()
    }
}

#[derive(Clone)]
struct ReqLog {
    text: String,
    speaker: Option<String>,
    at: Instant,
}

/// 记账翻译：发起时记下原文/说话人/时刻，再等名额放行后交给假翻译。
struct LoggedTranslator {
    inner: Arc<FakeTranslator>,
    log: Mutex<Vec<ReqLog>>,
    permits: tokio::sync::Semaphore,
}

impl LoggedTranslator {
    fn new(inner: Arc<FakeTranslator>, permits: usize) -> Arc<Self> {
        Arc::new(Self {
            inner,
            log: Mutex::new(Vec::new()),
            permits: tokio::sync::Semaphore::new(permits),
        })
    }
    fn reqs(&self) -> Vec<ReqLog> {
        self.log.lock().map(|v| v.clone()).unwrap_or_default()
    }
    fn release(&self, n: usize) {
        self.permits.add_permits(n);
    }
}

impl Translator for LoggedTranslator {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        if let Ok(mut v) = self.log.lock() {
            v.push(ReqLog {
                text: req.text.clone(),
                speaker: req.speaker.clone(),
                at: Instant::now(),
            });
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

fn draft_utts(rig: &Rig) -> Vec<u64> {
    let mut out = Vec::new();
    for d in rig.sink.drafts() {
        if d.stage == DraftStage::Draft && !out.contains(&d.utt_id) {
            out.push(d.utt_id);
        }
    }
    out
}

/// 在真实时间里轮询异步条件（最长 `secs` 秒）；超时返回 false。
async fn wait_async<F, Fut>(secs: u64, mut cond: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if cond().await {
            return true;
        }
        if Instant::now() >= deadline {
            return cond().await;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn diar_prompt_opts(
    asr: Arc<ScriptedAsr>,
    tagger: Arc<ScriptTagger>,
    tr: Arc<LoggedTranslator>,
    queue_max: u32,
) -> RigOpts {
    let mut o = RigOpts::new(
        Box::new(OnceAsrFactory::new(Box::new(AsrHandle(asr)))),
        Vec::new(),
    );
    o.tagger = Some(tagger as Arc<dyn SpeakerTagger>);
    o.translator = Some(tr as Arc<dyn Translator>);
    o.config_patch = Some(serde_json::json!({
        "pipeline": {"translate_queue_max": queue_max},
        "subtitle": {"trans_stream": false}
    }));
    o
}

/// #128：第一次尝试超时封口为无标签，标签在重识别之前到达——新尝试的提示词应带上它。
#[tokio::test]
async fn re_recognition_uses_label_known_before_the_new_attempt() {
    let gate = new_gate();
    let tagger = ScriptTagger::new({
        let g = Arc::clone(&gate);
        move |_, _| TagAction::Blocked(Some("spkA"), Arc::clone(&g))
    });
    let tr = LoggedTranslator::new(Arc::new(FakeTranslator::new(ok_steps(3))), 0);
    let asr = ScriptedAsr::new(vec!["alpha", "beta", "gamma first", "gamma second"], None);
    let rig = Rig::new(diar_prompt_opts(
        Arc::clone(&asr),
        Arc::clone(&tagger),
        Arc::clone(&tr),
        2,
    ));
    rig.start_session().await;
    rig.play(&tone_stream(3, 600, 1_000)).await;

    // 前两句的翻译被测试闸住，第三句因名额不足按原文暂缓（此刻封口为无标签）。
    assert!(
        wait_until(5, || tr.reqs().len() == 2).await,
        "前两句应已发起翻译"
    );
    assert!(
        wait_until(5, || draft_utts(&rig).len() >= 3).await,
        "应切出三句"
    );
    let c = draft_utts(&rig)[2];
    assert!(
        wait_async(5, || rig.pipeline.tr_deferred_has(c)).await,
        "第三句应在翻译暂缓队列"
    );

    // 标签在第一次尝试的窗口之后、重新识别之前到达。
    tokio::time::sleep(Duration::from_millis(250)).await;
    release_gate(&gate);
    assert!(
        wait_async(5, || rig.pipeline.diar_tagged(c)).await,
        "标签应已写入第三句的标注槽"
    );

    rig.pipeline.retry_for_test(c, vec![0.2; 1_600]);
    assert!(
        wait_until(5, || asr.done().len() >= 4).await,
        "重新识别应完成"
    );
    tr.release(8);
    assert!(
        wait_until(5, || tr.reqs().iter().any(|r| r.text == "gamma second")).await,
        "第三句应带新识别原文发起翻译：{:?}",
        tr.reqs()
            .iter()
            .map(|r| (&r.text, &r.speaker))
            .collect::<Vec<_>>()
    );
    let req = tr
        .reqs()
        .into_iter()
        .find(|r| r.text == "gamma second")
        .expect("third sentence translation");
    assert_eq!(
        req.speaker,
        Some("spkA".to_string()),
        "重识别应使用新尝试之前已知的标签"
    );
    rig.state.session_end();
}

/// #128：没有标签时，重识别要重新起算自己的 200ms 窗口，而不是沿用旧窗口。
#[tokio::test]
async fn re_recognition_arms_its_own_window() {
    let gate = new_gate();
    let tagger = ScriptTagger::new({
        let g = Arc::clone(&gate);
        move |_, _| TagAction::Blocked(None, Arc::clone(&g))
    });
    let tr = LoggedTranslator::new(Arc::new(FakeTranslator::new(ok_steps(2))), 8);
    let asr = ScriptedAsr::new(vec!["first text", "second text"], Some(1));
    let rig = Rig::new(diar_prompt_opts(
        Arc::clone(&asr),
        tagger,
        Arc::clone(&tr),
        6,
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 600, 1_000)).await;

    assert!(
        wait_until(5, || !draft_utts(&rig).is_empty()).await,
        "应切出一句"
    );
    let utt = draft_utts(&rig)[0];
    assert!(
        wait_async(5, || rig.pipeline.diar_wait_has(utt)).await,
        "第一次识别后应开启等标注窗口"
    );

    rig.pipeline.retry_for_test(utt, vec![0.2; 1_600]);
    assert!(wait_until(5, || asr.entered()).await, "重新识别应已开始");
    // 让旧尝试的 200ms 截止时间落在新识别进行中：旧定时器会提前放行翻译。
    tokio::time::sleep(Duration::from_millis(100)).await;
    asr.release();
    assert!(
        wait_until(5, || asr.done().len() >= 2).await,
        "重新识别应完成"
    );
    let t1 = asr.done()[1];
    assert!(
        wait_until(5, || !tr.reqs().is_empty()).await,
        "新尝试的窗口到期后应发起翻译"
    );
    let req = tr.reqs()[0].clone();
    let gap = req.at.saturating_duration_since(t1);
    assert!(
        gap >= Duration::from_millis(180),
        "翻译应等满新尝试的窗口（距新识别完成 {gap:?}）"
    );
    assert_eq!(req.speaker, None, "没有标签时应封口为无标签");
    assert_eq!(req.text, "second text", "提示词原文应来自新尝试");
    release_gate(&gate);
    rig.state.session_end();
}

/// #128：上一尝试还在飞的标注任务返回时，不得把新尝试的槽标记为已完成、提前封口新窗口。
#[tokio::test]
async fn stale_tagging_task_does_not_close_the_new_window() {
    let old_gate = new_gate();
    let new_gate = new_gate();
    let tagger = ScriptTagger::new({
        let old = Arc::clone(&old_gate);
        let new = Arc::clone(&new_gate);
        move |_, nth| match nth {
            0 => TagAction::Blocked(None, Arc::clone(&old)),
            _ => TagAction::Blocked(None, Arc::clone(&new)),
        }
    });
    let tr = LoggedTranslator::new(Arc::new(FakeTranslator::new(ok_steps(2))), 8);
    let asr = ScriptedAsr::new(vec!["first text", "second text"], Some(1));
    let rig = Rig::new(diar_prompt_opts(
        Arc::clone(&asr),
        tagger,
        Arc::clone(&tr),
        6,
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 600, 1_000)).await;

    assert!(
        wait_until(5, || !draft_utts(&rig).is_empty()).await,
        "应切出一句"
    );
    let utt = draft_utts(&rig)[0];
    assert!(
        wait_async(5, || rig.pipeline.diar_wait_has(utt)).await,
        "第一次识别后应开启等标注窗口"
    );

    rig.pipeline.retry_for_test(utt, vec![0.2; 1_600]);
    assert!(wait_until(5, || asr.entered()).await, "重新识别应已开始");
    // 让旧尝试的标注任务跨过新尝试的起点：它返回 None 时新窗口应仍在。
    tokio::time::sleep(Duration::from_millis(100)).await;
    asr.release();
    assert!(
        wait_until(5, || asr.done().len() >= 2).await,
        "重新识别应完成"
    );
    let t1 = asr.done()[1];

    // 旧尝试的标注任务先返回 None；新尝试的标注任务仍卡在另一道闸门上。
    release_gate(&old_gate);
    assert!(
        wait_until(5, || !tr.reqs().is_empty()).await,
        "新尝试的窗口到期后应发起翻译"
    );
    let req = tr.reqs()[0].clone();
    let gap = req.at.saturating_duration_since(t1);
    assert!(
        gap >= Duration::from_millis(180),
        "旧标注任务返回 None 不得提前封口新窗口（距新识别完成 {gap:?}）"
    );
    assert_eq!(req.speaker, None, "没有标签时应封口为无标签");
    assert_eq!(req.text, "second text", "提示词原文应来自新尝试");
    release_gate(&new_gate);
    rig.state.session_end();
}
#[tokio::test]
async fn stale_attempt_timer_never_translates() {
    let gate = new_gate();
    let tagger = ScriptTagger::new({
        let g = Arc::clone(&gate);
        move |_, _| TagAction::Blocked(None, Arc::clone(&g))
    });
    let tr = LoggedTranslator::new(Arc::new(FakeTranslator::new(ok_steps(2))), 8);
    let asr = ScriptedAsr::new(vec!["first text", "second text"], Some(1));
    let rig = Rig::new(diar_prompt_opts(
        Arc::clone(&asr),
        tagger,
        Arc::clone(&tr),
        6,
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 600, 1_000)).await;

    assert!(
        wait_until(5, || !draft_utts(&rig).is_empty()).await,
        "应切出一句"
    );
    let utt = draft_utts(&rig)[0];
    assert!(
        wait_async(5, || rig.pipeline.diar_wait_has(utt)).await,
        "第一次识别后应开启等标注窗口"
    );

    rig.pipeline.retry_for_test(utt, vec![0.2; 1_600]);
    assert!(wait_until(5, || asr.entered()).await, "重新识别应已开始");
    // 新识别完成时已越过旧窗口的截止时刻：旧定时器若未作废，会立刻发起翻译。
    tokio::time::sleep(Duration::from_millis(170)).await;
    asr.release();
    assert!(
        wait_until(5, || asr.done().len() >= 2).await,
        "重新识别应完成"
    );
    let t1 = asr.done()[1];
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        tr.reqs().is_empty(),
        "旧尝试的定时器不得发起翻译：{:?}",
        tr.reqs().iter().map(|r| &r.text).collect::<Vec<_>>()
    );
    assert!(
        !rig.pipeline.tr_inflight_has(utt).await,
        "旧尝试的定时器不得占住翻译名额"
    );
    assert!(
        wait_until(5, || !tr.reqs().is_empty()).await,
        "新尝试的窗口到期后应照常发起翻译"
    );
    let reqs = tr.reqs();
    assert_eq!(reqs.len(), 1, "只应发起一次翻译：{:?}", reqs.len());
    assert_eq!(reqs[0].text, "second text");
    let gap = reqs[0].at.saturating_duration_since(t1);
    assert!(
        gap >= Duration::from_millis(180),
        "新尝试的翻译应在自己的窗口之后发起（距新识别完成 {gap:?}）"
    );
    release_gate(&gate);
    rig.state.session_end();
}

/// #129：取消并在窗口内重识别，旧窗口的定时器不得翻译空原文，也不得占住翻译名额。
#[tokio::test]
async fn cancel_then_rerecognize_does_not_translate_empty_raw() {
    let gate = new_gate();
    let tagger = ScriptTagger::new({
        let g = Arc::clone(&gate);
        move |_, _| TagAction::Blocked(None, Arc::clone(&g))
    });
    let tr = LoggedTranslator::new(Arc::new(FakeTranslator::new(ok_steps(2))), 8);
    let asr = ScriptedAsr::new(vec!["first text", "second text"], Some(1));
    let rig = Rig::new(diar_prompt_opts(
        Arc::clone(&asr),
        tagger,
        Arc::clone(&tr),
        6,
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 600, 1_000)).await;

    assert!(
        wait_until(5, || !draft_utts(&rig).is_empty()).await,
        "应切出一句"
    );
    let utt = draft_utts(&rig)[0];
    assert!(
        wait_async(5, || rig.pipeline.diar_wait_has(utt)).await,
        "第一次识别后应开启等标注窗口"
    );

    rig.pipeline
        .cancel_and_retry_for_test(utt, vec![0.2; 1_600]);
    assert!(wait_until(5, || asr.entered()).await, "重新识别应已开始");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        tr.reqs().is_empty(),
        "识别未完成时不得发起翻译：{:?}",
        tr.reqs().iter().map(|r| &r.text).collect::<Vec<_>>()
    );
    assert!(
        !rig.pipeline.tr_inflight_has(utt).await,
        "空原文的翻译不得占住在途名额"
    );

    asr.release();
    assert!(
        wait_until(5, || !tr.reqs().is_empty()).await,
        "识别完成后应走正常翻译路径"
    );
    let reqs = tr.reqs();
    assert_eq!(reqs.len(), 1, "只应有一次真实翻译");
    assert_eq!(reqs[0].text, "second text", "翻译应使用新的识别原文");
    assert_eq!(reqs[0].speaker, None);
    release_gate(&gate);
    rig.state.session_end();
}

/// #129：只取消一句：等标注窗口随句一起摘掉，旧截止时刻过后也没有任何翻译。
#[tokio::test]
async fn cancelled_sentence_leaves_no_wait_behind() {
    let gate = new_gate();
    let tagger = ScriptTagger::new({
        let g = Arc::clone(&gate);
        move |_, _| TagAction::Blocked(None, Arc::clone(&g))
    });
    let tr = LoggedTranslator::new(Arc::new(FakeTranslator::new(ok_steps(1))), 8);
    let asr = ScriptedAsr::new(vec!["only text"], None);
    let rig = Rig::new(diar_prompt_opts(
        Arc::clone(&asr),
        tagger,
        Arc::clone(&tr),
        6,
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 600, 1_000)).await;

    assert!(
        wait_until(5, || !draft_utts(&rig).is_empty()).await,
        "应切出一句"
    );
    let utt = draft_utts(&rig)[0];
    assert!(
        wait_async(5, || rig.pipeline.diar_wait_has(utt)).await,
        "第一次识别后应开启等标注窗口"
    );

    rig.pipeline.cancel_utt_for_test(utt);
    assert!(
        !rig.pipeline.diar_wait_has(utt).await,
        "取消后不得留下等标注窗口"
    );
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(
        tr.reqs().is_empty(),
        "取消的句子不得发起翻译：{:?}",
        tr.reqs().iter().map(|r| &r.text).collect::<Vec<_>>()
    );
    assert!(!rig.pipeline.tr_inflight_has(utt).await, "翻译名额应已释放");
    assert!(
        rig.sink.finals().is_empty(),
        "取消的句子不得定稿：{:?}",
        rig.sink.finals().len()
    );
    release_gate(&gate);
    rig.state.session_end();
}

/// #129：旧尝试的定时器消息在新尝试开始之后送达，必须什么都不做。
#[tokio::test]
async fn stale_wait_message_after_new_attempt_is_ignored() {
    let gate = new_gate();
    let tagger = ScriptTagger::new({
        let g = Arc::clone(&gate);
        move |_, _| TagAction::Blocked(None, Arc::clone(&g))
    });
    let tr = LoggedTranslator::new(Arc::new(FakeTranslator::new(ok_steps(2))), 8);
    let asr = ScriptedAsr::new(vec!["first text", "second text"], Some(1));
    let rig = Rig::new(diar_prompt_opts(
        Arc::clone(&asr),
        tagger,
        Arc::clone(&tr),
        6,
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 600, 1_000)).await;

    assert!(
        wait_until(5, || !draft_utts(&rig).is_empty()).await,
        "应切出一句"
    );
    let utt = draft_utts(&rig)[0];
    assert!(
        wait_async(5, || rig.pipeline.diar_wait_has(utt)).await,
        "第一次识别后应开启等标注窗口"
    );

    rig.pipeline.retry_for_test(utt, vec![0.2; 1_600]);
    assert!(wait_until(5, || asr.entered()).await, "重新识别应已开始");
    // 新识别完成时旧窗口刚过：旧消息应已入队，但在新窗口到期前不得放行翻译。
    tokio::time::sleep(Duration::from_millis(170)).await;
    asr.release();
    assert!(
        wait_until(5, || asr.done().len() >= 2).await,
        "重新识别应完成"
    );
    let t1 = asr.done()[1];
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        tr.reqs().is_empty(),
        "旧尝试的窗口消息不得发起翻译：{:?}",
        tr.reqs().iter().map(|r| &r.text).collect::<Vec<_>>()
    );

    assert!(
        wait_until(5, || !tr.reqs().is_empty()).await,
        "新尝试的窗口到期后应照常发起翻译"
    );
    let reqs = tr.reqs();
    assert_eq!(reqs.len(), 1, "只应发起一次翻译");
    assert_eq!(reqs[0].text, "second text");
    let gap = reqs[0].at.saturating_duration_since(t1);
    assert!(
        gap >= Duration::from_millis(180),
        "翻译应在新的窗口之后发起（距新识别完成 {gap:?}）"
    );
    release_gate(&gate);
    rig.state.session_end();
}

/// #129：不变量落在 `spawn_translate_now` 上——识别未完成（原文为空）时直接调用也不得发起。
#[tokio::test]
async fn spawn_translate_now_precondition() {
    let tagger = ScriptTagger::new(|_, _| TagAction::Now(None));
    let tr = LoggedTranslator::new(Arc::new(FakeTranslator::new(ok_steps(1))), 8);
    let asr = ScriptedAsr::new(vec!["only text"], Some(0));
    let rig = Rig::new(diar_prompt_opts(
        Arc::clone(&asr),
        tagger,
        Arc::clone(&tr),
        6,
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 600, 1_000)).await;

    assert!(
        wait_until(5, || !draft_utts(&rig).is_empty()).await,
        "应切出一句"
    );
    let utt = draft_utts(&rig)[0];
    assert!(wait_until(5, || asr.entered()).await, "识别应已开始");

    rig.pipeline.translate_now_for_test(utt);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        tr.reqs().is_empty(),
        "识别未完成时 spawn_translate_now 不得发起翻译：{:?}",
        tr.reqs().iter().map(|r| &r.text).collect::<Vec<_>>()
    );
    assert!(
        !rig.pipeline.tr_inflight_has(utt).await,
        "被拦下的发起不得占住在途名额"
    );

    asr.release();
    assert!(
        wait_until(5, || tr.reqs().iter().any(|r| r.text == "only text")).await,
        "识别完成后应正常翻译：{:?}",
        tr.reqs().iter().map(|r| &r.text).collect::<Vec<_>>()
    );
    rig.state.session_end();
}

/// #128/08b：识别失败但音频已保留时，已产出的标签随槽留给重识别直接使用，不重跑标注。
#[tokio::test]
async fn asr_failure_keeps_the_label_for_the_retry() {
    let gate = new_gate();
    let tagger = ScriptTagger::new({
        let g = Arc::clone(&gate);
        move |_, nth| match nth {
            0 => TagAction::Now(Some("spkA")),
            _ => TagAction::Blocked(None, Arc::clone(&g)),
        }
    });
    let tr = LoggedTranslator::new(Arc::new(FakeTranslator::new(ok_steps(2))), 8);
    // 第一次调用直接失败（不消费文本），重识别拿到 "retry text"。
    let asr = ScriptedAsr::with_fail(vec!["retry text"], Some(0), Some(0));
    let rig = Rig::new(diar_prompt_opts(
        Arc::clone(&asr),
        tagger,
        Arc::clone(&tr),
        6,
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 600, 1_000)).await;

    assert!(
        wait_until(5, || !draft_utts(&rig).is_empty()).await,
        "应切出一句"
    );
    let utt = draft_utts(&rig)[0];
    assert!(wait_until(5, || asr.entered()).await, "识别应已开始");
    // 标注先于识别失败产出：它属于这段音频，重识别应直接复用。
    assert!(
        wait_async(5, || rig.pipeline.diar_tagged(utt)).await,
        "标注应已产出"
    );
    asr.release();
    assert!(
        wait_until(5, || rig
            .sink
            .drafts()
            .iter()
            .any(|d| d.utt_id == utt && matches!(d.stage, DraftStage::Cancel)))
        .await,
        "识别失败应撤掉草稿行"
    );

    rig.pipeline.retry_for_test(utt, vec![0.2; 1_600]);
    assert!(
        wait_until(5, || !tr.reqs().is_empty()).await,
        "重识别应发起翻译"
    );
    let req = tr.reqs()[0].clone();
    assert_eq!(req.text, "retry text", "原文应来自重识别");
    assert_eq!(
        req.speaker,
        Some("spkA".to_string()),
        "重识别应直接复用失败前已产出的标签，不重跑标注"
    );
    release_gate(&gate);
    rig.state.session_end();
}

/// #128/#129：等标注窗口的代际必须在 actor 内唯一——取消后重新登记的句子拿不到旧代际，
/// 旧代际的到期消息既不能发起翻译，也不能提前摘掉新窗口。
#[tokio::test]
async fn old_wait_generation_cannot_close_the_new_window() {
    let gate = new_gate();
    let tagger = ScriptTagger::new({
        let g = Arc::clone(&gate);
        move |_, _| TagAction::Blocked(None, Arc::clone(&g))
    });
    let tr = LoggedTranslator::new(Arc::new(FakeTranslator::new(ok_steps(2))), 8);
    let asr = ScriptedAsr::new(vec!["first text", "second text"], None);
    let rig = Rig::new(diar_prompt_opts(
        Arc::clone(&asr),
        tagger,
        Arc::clone(&tr),
        6,
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 600, 1_000)).await;

    assert!(
        wait_until(5, || !draft_utts(&rig).is_empty()).await,
        "应切出一句"
    );
    let utt = draft_utts(&rig)[0];
    assert!(
        wait_async(5, || rig.pipeline.diar_wait_has(utt)).await,
        "第一次识别后应开启等标注窗口"
    );
    let first = rig
        .pipeline
        .diar_wait_attempt(utt)
        .await
        .expect("第一次窗口应有代际");

    rig.pipeline
        .cancel_and_retry_for_test(utt, vec![0.2; 1_600]);
    assert!(
        wait_until(5, || asr.done().len() >= 2).await,
        "重新识别应完成"
    );
    assert!(
        wait_async(5, || rig.pipeline.diar_wait_has(utt)).await,
        "新尝试应开启自己的等标注窗口"
    );
    let second = rig
        .pipeline
        .diar_wait_attempt(utt)
        .await
        .expect("第二次窗口应有代际");
    assert_ne!(
        second, first,
        "识别尝试代际必须在 actor 内唯一：重建不得拿回旧值"
    );

    // 旧代际到期：不得放行翻译，也不得占住名额。
    rig.pipeline.fire_diar_wait(utt, first);
    assert!(
        !rig.pipeline.tr_inflight_has(utt).await,
        "旧代际到期不得占住翻译名额"
    );
    assert!(
        tr.reqs().is_empty(),
        "旧代际到期不得发起翻译：{:?}",
        tr.reqs().iter().map(|r| &r.text).collect::<Vec<_>>()
    );

    // 当前代际到期：照常发起，原文来自新尝试。
    rig.pipeline.fire_diar_wait(utt, second);
    assert!(
        wait_until(5, || !tr.reqs().is_empty()).await,
        "当前代际到期应照常发起翻译"
    );
    assert_eq!(tr.reqs()[0].text, "second text");
    release_gate(&gate);
    rig.state.session_end();
}
