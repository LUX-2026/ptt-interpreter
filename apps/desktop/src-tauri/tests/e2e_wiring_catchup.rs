//! 旁听朗读追赶变速的真实装配断言（U4b / N-030）：经 `composition::root::compose` 装配真实旁听 actor +
//! 真实状态机 + 真实翻译链路（本地 wiremock 假接口），只把“朗读后端”换成慢速录制替身。
//! 断言：朗读队列积压 ≥L1 后，actor 交给朗读后端的倍速 >1 且 ≤`voice.catchup.max_rate`，`playback_backlog` 事件带同样的真实 rate；
//! 积压读空后恢复 1.0（并再发一次事件）；`voice.catchup.enabled=false` 时恒 1.0。
//! 自带最小夹具（与 e2e_wiring.rs 互不依赖）。变速听感属真机项（README.md「已知限制」）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ptt_app::composition::platform_events::DeviceFeed;
use ptt_app::composition::root::{compose, Emit, Engines, Root, RootDeps};
use ptt_app::composition::tts_wiring::TtsLayout;
use ptt_app::composition::Services;
use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::{tone_stream, wait_until, EnergyVadFactory, LangAsr};
use ptt_app::listen::ports::{AsrFactory, ListenAsr, ListenVoice};
use ptt_platform::mock::{self, MockHandles};
use ptt_platform::{
    AudioFrame, BoxFuture, FrameSource, PResult, PlatformServices, VirtualMicOpener,
    VirtualMicWriter,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct EnAsr;

impl AsrFactory for EnAsr {
    fn create(&self) -> Result<Box<dyn ListenAsr>, ptt_asr::AsrError> {
        Ok(Box::new(LangAsr {
            text: "Hello everyone this meeting starts now".into(),
            lang: "en",
        }))
    }
}

/// 耳机/虚拟麦写入端：本测试不关心样本，只要能打开。
struct NullWriter;

impl VirtualMicWriter for NullWriter {
    fn push_pcm24k(&self, _pcm: &[i16]) -> usize {
        0
    }
    fn flush(&self) -> usize {
        0
    }
    fn check_alive(&self) -> PResult<()> {
        Ok(())
    }
}

struct NullOpener;

impl VirtualMicOpener for NullOpener {
    fn open(&self) -> PResult<Arc<dyn VirtualMicWriter>> {
        Ok(Arc::new(NullWriter))
    }
}

/// 慢速朗读替身：每句“播” `play_ms`（可被取消），记录收到的倍速。
struct SlowVoice {
    play_ms: u64,
    rates: Mutex<Vec<f32>>,
}

impl ListenVoice for SlowVoice {
    fn speak(
        &self,
        _text: String,
        _lang: ptt_core::Lang,
        rate: f32,
        cancel: CancellationToken,
    ) -> BoxFuture<Result<(), ptt_core::AppError>> {
        self.rates.lock().unwrap().push(rate);
        let ms = self.play_ms;
        Box::pin(async move {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(ms)) => {}
                () = cancel.cancelled() => {}
            }
            Ok(())
        })
    }
}

struct Rig {
    root: Root,
    events: Arc<Mutex<Vec<Outbound>>>,
    voice: Arc<SlowVoice>,
    mock: MockHandles,
    _srv: MockServer,
    _svc: PlatformServices,
}

async fn rig(catchup: serde_json::Value) -> Rig {
    let srv = MockServer::start().await;
    let body = json!({
        "id": "x", "object": "chat.completion", "model": "m-1",
        "choices": [{"index": 0, "finish_reason": "stop",
            "message": {"role": "assistant", "content": "译文"}}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8}
    })
    .to_string();
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(body.into_bytes(), "application/json"),
        )
        .mount(&srv)
        .await;

    let (svc, mock) = mock::build();
    let services = Services::in_memory();
    let model_roots = services.model_roots.clone();
    services
        .config
        .set_patch(&json!({
            "llm": {
                "backends": {"mock": {
                    "kind": "openai_compat",
                    "base_url": format!("{}/v1/", srv.uri()),
                    "model": "m-1",
                    "api_key": "sk-test-not-a-real-key"
                }},
                "tasks": {
                    "translate": {"primary": "mock", "mode": "cloud"},
                    "minutes": {"enabled": false},
                    "background": {"enabled": false}
                }
            },
            "listen": {"voice": true, "enabled": true},
            "pipeline": {"tts_queue_max": 10},
            "voice": {"catchup": catchup}
        }))
        .unwrap();

    let voice = Arc::new(SlowVoice {
        play_ms: 1_500,
        rates: Mutex::new(Vec::new()),
    });
    let events: Arc<Mutex<Vec<Outbound>>> = Arc::new(Mutex::new(Vec::new()));
    let (e1, e2) = (events.clone(), events.clone());
    let output = Arc::clone(&svc.output);
    let root = compose(RootDeps {
        platform: &svc,
        engines: Engines {
            asr: Arc::new(EnAsr),
            vad: Arc::new(EnergyVadFactory),
            draft: None,
            tune: Arc::default(),
            tagger: None,
            listen_voice: Some(voice.clone()),
            vmic: Arc::new(NullOpener),
            headphone: Arc::new(NullOpener),
            headphone_pref: Arc::new(std::sync::RwLock::new(Default::default())),
            cloud_connector: None,
        },
        device_feed: DeviceFeed {
            inventory: Arc::new(move || {
                output.list_devices().ok().map(|devices| {
                    ptt_platform::device_events::DeviceInventory {
                        devices,
                        default_input: None,
                        default_output: None,
                    }
                })
            }),
            rates: None,
        },
        tts: TtsLayout {
            resource_dir: None,
            data_dir: None,
            model_roots,
            // 集成夹具不合成真实声音；给引擎一个合法线程值即可。
            threads: 2,
        },
        hardware: ptt_capability::HardwareInfo {
            chip: ptt_capability::Chip::AppleSilicon,
            cores: 8,
            ram_bytes: 16 << 30,
            os: ptt_capability::OsVersion::MIN_SUPPORTED,
        },
        emit: Emit {
            applied: Arc::new(move |a| e1.lock().unwrap().extend(a.events.iter().cloned())),
            out: Arc::new(move |ev| e2.lock().unwrap().push(ev.clone())),
        },
        rt: tokio::runtime::Handle::current(),
        services,
    });
    Rig {
        root,
        events,
        voice,
        mock,
        _srv: srv,
        _svc: svc,
    }
}

impl Rig {
    /// 会议里连续说 `n` 句（每句 1s 音 + 1s 静音）。
    async fn meeting(&self, n: usize) {
        let pcm = tone_stream(n, 1000, 1000);
        for chunk in pcm.chunks(1_600) {
            self.mock.capture.push_frame(AudioFrame {
                samples: Arc::from(chunk.to_vec()),
                sample_rate: 16_000,
                channels: 1,
                ts_mono_ns: 0,
                source: FrameSource::SystemMix,
            });
            tokio::task::yield_now().await;
        }
    }

    fn rates(&self) -> Vec<f32> {
        self.voice.rates.lock().unwrap().clone()
    }

    fn backlog_rates(&self) -> Vec<f32> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|o| match o {
                Outbound::Ui(UiOut::PlaybackBacklog(e)) => Some(e.data.rate),
                _ => None,
            })
            .collect()
    }
}

/// 积压 → 朗读倍速 1.1..=1.3 且事件带真实 rate；读空后恢复 1.0。
#[tokio::test]
async fn e2e_wiring_catchup_rate_rises_with_backlog_and_recovers() {
    let r = rig(json!({"skip_to_latest": false})).await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.meeting(6).await;
    assert!(
        wait_until(25, || r.rates().iter().any(|v| *v > 1.0)).await,
        "积压时应有变速朗读，实际倍速序列 {:?}",
        r.rates()
    );
    let rates = r.rates();
    assert!(
        rates.iter().all(|v| (1.0..=1.3 + 1e-4).contains(v)),
        "倍速须在 1.0..=max_rate(1.3) 内：{rates:?}"
    );
    assert!(
        wait_until(5, || r.backlog_rates().iter().any(|v| *v > 1.0)).await,
        "playback_backlog 事件须带真实 rate>1"
    );
    // 句子读完、队列清空后恢复 1.0 并通知前端。
    assert!(
        wait_until(30, || r
            .backlog_rates()
            .last()
            .is_some_and(|v| (*v - 1.0).abs() < 1e-3))
        .await,
        "积压消除后应发 rate=1.0，事件 rate 序列 {:?}",
        r.backlog_rates()
    );
    r.root.state.session_end();
    r.root.shutdown();
}

/// 关闭追赶（`voice.catchup.enabled=false`）：恒原速、不发变速事件。
#[tokio::test]
async fn e2e_wiring_catchup_disabled_keeps_rate_1() {
    let r = rig(json!({"enabled": false})).await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.meeting(4).await;
    assert!(wait_until(20, || r.rates().len() >= 3).await, "应朗读多句");
    assert!(
        r.rates().iter().all(|v| (*v - 1.0).abs() < 1e-6),
        "{:?}",
        r.rates()
    );
    assert!(r.backlog_rates().iter().all(|v| (*v - 1.0).abs() < 1e-6));
    r.root.state.session_end();
    r.root.shutdown();
}

/// 追赶提示不能“挂死”：加速中结束会议（清队列、在途句被作废），前端马上收到 rate=1.0 撤下提示，
/// 不必等队列自然读空（会议已结束就不会再有“读空”）。
#[tokio::test]
async fn e2e_wiring_catchup_rate_resets_to_1_when_session_ends_mid_backlog() {
    let r = rig(json!({"skip_to_latest": false})).await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.meeting(6).await;
    assert!(
        wait_until(25, || r.backlog_rates().iter().any(|v| *v > 1.0)).await,
        "先要进入追赶：{:?}",
        r.backlog_rates()
    );
    let n = r.backlog_rates().len();
    r.root.state.session_end();
    assert!(
        wait_until(5, || r
            .backlog_rates()
            .iter()
            .skip(n)
            .any(|v| (*v - 1.0).abs() < 1e-3))
        .await,
        "结束会议后应发 rate=1.0：{:?}",
        r.backlog_rates()
    );
    r.root.shutdown();
}
