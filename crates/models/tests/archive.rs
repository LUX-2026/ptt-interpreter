//! 集成（slow）：压缩包下载后解压、标志文件缺失时重装。
mod common;

use common::test_server::{Route, TestServer};
use common::{manifest, noprog, sha, store, tar_bz2_bytes};
use ptt_models::store::UnlimitedDisk;
use ptt_models::ModelState;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn archive_is_extracted() {
    let bytes = tar_bz2_bytes(&[("pkg/model.onnx", b"weights")]);
    let s = TestServer::start(vec![("/pkg.tar.bz2", Route::Body(bytes.clone()))]).await;
    let inst = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"p","name":"pkg","size_bytes":{},"sha256":"{}","urls":{{"modelscope":"{}"}}}}"#,
        bytes.len(),
        sha(&bytes),
        s.url("/pkg.tar.bz2")
    ));
    let st = store(m, inst.path(), Arc::new(UnlimitedDisk), false);
    let p = st
        .ensure("p", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(std::fs::read(p.join("pkg/model.onnx")).unwrap(), b"weights");
    assert_eq!(st.state("p").unwrap(), ModelState::Ready);
}

#[tokio::test]
async fn archive_model_whose_directory_was_deleted_or_lost_a_marker_file_is_reinstalled() {
    let bytes = tar_bz2_bytes(&[("pkg/a.bin", b"x"), ("pkg/sub/b.bin", b"y")]);
    let s = TestServer::start(vec![("/pkg.tar.bz2", Route::Body(bytes.clone()))]).await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"p","name":"pkg","size_bytes":{},"sha256":"{}","marker_files":["a.bin","sub/b.bin"],"urls":{{"modelscope":"{}"}}}}"#,
        bytes.len(),
        sha(&bytes),
        s.url("/pkg.tar.bz2")
    ));
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    st.ensure("p", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(st.state("p").unwrap(), ModelState::Ready);
    // 目录被删、标记还在：必须判缺失并真的重装。
    std::fs::remove_dir_all(d.path().join("pkg")).unwrap();
    assert_eq!(st.state("p").unwrap(), ModelState::Missing);
    let hits = s.hits();
    st.ensure("p", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert!(s.hits() > hits, "应重新下载");
    assert_eq!(std::fs::read(d.path().join("pkg/sub/b.bin")).unwrap(), b"y");
    // 目录在但缺标志性文件：同样缺失并重装。
    std::fs::remove_file(d.path().join("pkg/sub/b.bin")).unwrap();
    assert_eq!(st.state("p").unwrap(), ModelState::Missing);
    assert_eq!(st.check("p").await.unwrap(), ModelState::Missing);
    st.ensure("p", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert!(d.path().join("pkg/sub/b.bin").exists());
}
