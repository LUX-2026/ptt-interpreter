//! 集成（slow）：sha256 校验、损坏检测与修复。
mod common;

use common::test_server::{Route, TestServer};
use common::{manifest, noprog, sha, store};
use ptt_models::store::UnlimitedDisk;
use ptt_models::ModelState;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn check_detects_corruption_and_repair_redownloads() {
    let data = vec![9u8; 3000];
    let s = TestServer::start(vec![("/a.onnx", Route::Body(data.clone()))]).await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":3000,"sha256":"{}","urls":{{"modelscope":"{}"}}}}"#,
        sha(&data),
        s.url("/a.onnx")
    ));
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    let p = st
        .ensure("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(st.check("a").await.unwrap(), ModelState::Ready);
    std::fs::write(&p, b"corrupt").unwrap();
    assert_eq!(st.check("a").await.unwrap(), ModelState::Corrupt);
    st.repair("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), data);
    let hits = s.hits();
    st.repair("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(s.hits(), hits, "健康模型修复不应下载");
}
