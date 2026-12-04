//! 集成（slow）：并发 ensure 只下载一次。
mod common;

use common::test_server::{Route, TestServer};
use common::{manifest, noprog, sha, store};
use ptt_models::store::UnlimitedDisk;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn concurrent_ensure_downloads_once() {
    let data = vec![5u8; 200_000];
    let s = TestServer::start(vec![("/a.onnx", Route::Body(data.clone()))]).await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":200000,"sha256":"{}","urls":{{"modelscope":"{}"}}}}"#,
        sha(&data),
        s.url("/a.onnx")
    ));
    let st = Arc::new(store(m, d.path(), Arc::new(UnlimitedDisk), false));
    let (s1, s2) = (st.clone(), st.clone());
    let t1 =
        tokio::spawn(async move { s1.ensure("a", &CancellationToken::new(), &noprog()).await });
    let t2 =
        tokio::spawn(async move { s2.ensure("a", &CancellationToken::new(), &noprog()).await });
    let (p1, p2) = (t1.await.unwrap().unwrap(), t2.await.unwrap().unwrap());
    assert_eq!(p1, p2);
    assert_eq!(s.hits(), 1, "并发 ensure 只应下载一次");
    assert_eq!(std::fs::read(&p1).unwrap(), data);
}
