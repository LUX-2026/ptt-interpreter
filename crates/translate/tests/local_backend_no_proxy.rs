//! 评审 P2 #6：本地后端（Ollama/LM Studio）的 genai 客户端不得走系统/环境代理；云后端照常尊重代理。
//!
//! 单独的集成测试二进制（独占一个进程）：要改进程环境变量 `HTTP_PROXY`，不能和别的单测并行。
//! 做法：起两个 wiremock——“代理”与“后端”；把 `HTTP_PROXY` 指向“代理”后分别用本地/云后端各发一次请求，
//! 本地的必须直达后端（代理 0 次），云的会经代理（证明环境变量确实生效，所以上面的“0 次”才有意义）。

use std::time::Duration;

use ptt_core::{Chain, Lang, UtteranceId};
use ptt_translate::genai_backend::GenaiTranslator;
use ptt_translate::router::BackendSpec;
use ptt_translate::secret::Secret;
use ptt_translate::{TranslateRequest, Translator};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn ok_body() -> String {
    serde_json::json!({
        "id": "x", "object": "chat.completion", "model": "m-1",
        "choices": [{"index": 0, "finish_reason": "stop",
            "message": {"role": "assistant", "content": "你好"}}],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
    })
    .to_string()
}

fn req() -> TranslateRequest {
    TranslateRequest {
        id: UtteranceId(1),
        chain: Chain::Listen,
        src_lang: Lang::new("en"),
        dst_lang: Lang::new("zh"),
        text: "Hello".into(),
        speaker: None,
        context: vec![],
        system: "SYS".into(),
        max_tokens: 32,
        fixes: false,
    }
}

fn spec(kind: &str, url: &str) -> BackendSpec {
    BackendSpec {
        name: "b".into(),
        kind: kind.into(),
        base_url: url.into(),
        model: "m-1".into(),
    }
}

#[tokio::test]
async fn local_backend_bypasses_env_proxy_cloud_backend_uses_it() {
    let proxy = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(ok_body().into_bytes(), "application/json"),
        )
        .mount(&proxy)
        .await;
    let backend = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(ok_body().into_bytes(), "application/json"),
        )
        .mount(&backend)
        .await;

    // 本进程只有这一个测试，设置环境变量不会影响别的用例（reqwest 在构建客户端时读取）。
    for k in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        std::env::set_var(k, proxy.uri());
    }
    for k in ["NO_PROXY", "no_proxy"] {
        std::env::remove_var(k);
    }

    let url = format!("{}/v1/", backend.uri());
    let local =
        GenaiTranslator::new(&spec("lmstudio", &url), None, Duration::from_secs(5)).unwrap();
    local.translate(&req()).await.unwrap();
    assert!(
        proxy.received_requests().await.unwrap().is_empty(),
        "本地后端的请求不得经过代理"
    );
    assert_eq!(backend.received_requests().await.unwrap().len(), 1);

    let cloud = GenaiTranslator::new(
        &spec("openai_compat", &url),
        Some(&Secret::new("sk-test")),
        Duration::from_secs(5),
    )
    .unwrap();
    // 允许丢弃：等待后台任务/线程结束，结果不参与断言
    let _ = cloud.translate(&req()).await;
    assert!(
        !proxy.received_requests().await.unwrap().is_empty(),
        "云后端按环境变量走代理（证明代理环境变量在本测试里确实生效）"
    );
}
