//! 集成（slow）：磁盘空间预检。
mod common;

use common::test_server::{Route, TestServer};
use common::{manifest, noprog, store, store_dir, tree_json, Tiny, TREE};
use ptt_models::ModelError;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn disk_full_checked_before_download() {
    let d = tempfile::tempdir().unwrap();
    let m = manifest(
        r#"{"id":"a","name":"a","size_bytes":5000,"sha256":"ab","urls":{"github":"http://127.0.0.1:1/a.onnx"}}"#,
    );
    let st = store(m, d.path(), Arc::new(Tiny), false);
    let e = st
        .ensure("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap_err();
    assert!(matches!(e, ModelError::DiskFull { .. }));
}

#[tokio::test]
async fn hf_directory_checks_disk_before_downloading() {
    let w = vec![1u8; 100];
    let s = TestServer::start(vec![(TREE, Route::Body(tree_json(&[("w.bin", &w, true)])))]).await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"q","name":"Q","sha256":"ab","urls":{{"modelscope":"{}"}}}}"#,
        s.url("/org/repo")
    ));
    let st = store_dir(m, d.path(), &[&s], Arc::new(Tiny));
    let e = st
        .ensure("q", &CancellationToken::new(), &noprog())
        .await
        .unwrap_err();
    assert!(matches!(e, ModelError::DiskFull { needed: 100, .. }), "{e}");
}
