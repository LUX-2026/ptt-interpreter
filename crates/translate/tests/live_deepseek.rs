//! Live DeepSeek smoke test. Ignored by default: it sends one tiny paid text request.
//!
//! Run (release gate only): `DPS_API_KEY=... cargo nextest run -p ptt-translate --run-ignored ignored-only -E 'binary(live_deepseek)'`.
//! Optional: `PTT_LIVE_DEEPSEEK_MODEL` (default `deepseek-chat`). Never prints request or response text.

#![allow(clippy::expect_used, clippy::panic)]

use std::time::Duration;

use ptt_core::{Chain, Lang, UtteranceId};
use ptt_translate::genai_backend::GenaiTranslator;
use ptt_translate::router::BackendSpec;
use ptt_translate::secret::Secret;
use ptt_translate::{TranslateRequest, Translator};

#[tokio::test]
#[ignore = "live DeepSeek call; needs DPS_API_KEY and costs a few tokens"]
async fn deepseek_translates_a_short_sentence() {
    let key = std::env::var("DPS_API_KEY").expect("DPS_API_KEY is not set");
    let model =
        std::env::var("PTT_LIVE_DEEPSEEK_MODEL").unwrap_or_else(|_| "deepseek-chat".to_owned());
    let spec = BackendSpec {
        name: "live-deepseek".into(),
        kind: "deepseek".into(),
        base_url: "https://api.deepseek.com/v1/".into(),
        model,
    };
    let translator = GenaiTranslator::new(&spec, Some(&Secret::new(key)), Duration::from_secs(30))
        .expect("build DeepSeek client");
    let request = TranslateRequest {
        id: UtteranceId(1),
        chain: Chain::Listen,
        src_lang: Lang::new("en"),
        dst_lang: Lang::new("zh"),
        text: "Good morning, everyone.".into(),
        speaker: None,
        context: vec![],
        system: "Translate the user's sentence into Chinese. Reply with the translation only."
            .into(),
        max_tokens: 64,
        fixes: false,
    };
    let response = translator
        .translate(&request)
        .await
        .expect("DeepSeek translate failed");
    assert!(
        response
            .text
            .chars()
            .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
        "response has no Chinese characters (length {})",
        response.text.chars().count()
    );
}
