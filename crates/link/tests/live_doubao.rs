//! Live Doubao AST 2.0 handshake smoke test. Ignored by default.
//!
//! It opens the WebSocket with the real `X-Api-Key` and resource id and expects the upgrade to be accepted.
//! No audio is sent, so no interpretation session is billed. A wrong or expired key fails with an auth error.
//!
//! Run (release gate only): `DOUBAO_API_KEY=... cargo nextest run -p ptt-link --run-ignored ignored-only -E 'binary(live_doubao)'`.

#![allow(clippy::expect_used, clippy::panic)]

use ptt_link::doubao::{DoubaoConfig, ENDPOINT};
use ptt_link::ws::connect_with_headers;

#[tokio::test]
#[ignore = "live Doubao handshake; needs DOUBAO_API_KEY"]
async fn doubao_accepts_the_api_key_handshake() {
    let key = std::env::var("DOUBAO_API_KEY").expect("DOUBAO_API_KEY is not set");
    let config = DoubaoConfig::new(key, "zh", "en");
    let headers = config.headers().expect("build handshake headers");
    let result = connect_with_headers(ENDPOINT, &headers).await;
    assert!(
        result.is_ok(),
        "Doubao handshake rejected: {:?}",
        result.err()
    );
}
