//! 需要访问 store 私有成员（partial/partial_src/marker/cfg）的单元测试；
//! 只用公开 API 的 store 测试在 `crates/models/tests/` 下按主题分文件（见 CONTRIBUTING.md「测试与检查」）。
use super::*;
use crate::common::test_server::{Route, TestServer};
use crate::common::{manifest, noprog, sha, store, tar_bz2_bytes, visible_entries, Tiny};

#[tokio::test]
async fn hash_mismatch_reports_e_model_hash_and_leaves_nothing() {
    let data = vec![1u8; 2000];
    let s = TestServer::start(vec![("/a.onnx", Route::Body(data))]).await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":2000,"sha256":"{}","urls":{{"modelscope":"{}"}}}}"#,
        "0".repeat(64),
        s.url("/a.onnx")
    ));
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    let e = st
        .ensure("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap_err();
    assert_eq!(e.code(), "E_MODEL_HASH");
    assert_eq!(st.state("a").unwrap(), ModelState::Missing);
    assert!(!st.partial("a").exists());
}

#[tokio::test]
async fn failed_extraction_leaves_no_half_install() {
    let bytes = tar_bz2_bytes(&[("pkg/a", &[1u8; 600]), ("pkg/b", &[2u8; 600])]);
    let s = TestServer::start(vec![("/pkg.tar.bz2", Route::Body(bytes.clone()))]).await;
    let inst = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"p","name":"pkg","size_bytes":{},"sha256":"{}","urls":{{"modelscope":"{}"}}}}"#,
        bytes.len(),
        sha(&bytes),
        s.url("/pkg.tar.bz2")
    ));
    let mut st = store(m, inst.path(), Arc::new(UnlimitedDisk), false);
    st.cfg.max_extract_bytes = 1000; // 第二个条目时超限，中途失败
    let e = st
        .ensure("p", &CancellationToken::new(), &noprog())
        .await
        .unwrap_err();
    assert!(matches!(e, ModelError::Extract(_)), "{e}");
    assert!(visible_entries(inst.path()).is_empty());
    assert_eq!(st.state("p").unwrap(), ModelState::Missing);
    assert!(!st.partial("p").exists());
    let tmp = inst.path().join(".tmp");
    assert!(!tmp.exists() || std::fs::read_dir(tmp).unwrap().next().is_none());
}

#[tokio::test]
async fn hash_mismatch_removes_partial_and_next_ensure_recovers() {
    let data = vec![1u8; 2000];
    let s = TestServer::start(vec![("/a.onnx", Route::Body(data.clone()))]).await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":2000,"sha256":"{}","urls":{{"modelscope":"{}"}}}}"#,
        sha(&data),
        s.url("/a.onnx")
    ));
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    // 预置与期望等长、内容错误、来源不明的 partial：
    // 旧逻辑 existing==exp 直接 Completed 并校验失败；现在必须清除并重新下载。
    std::fs::create_dir_all(st.partial("a").parent().unwrap()).unwrap();
    std::fs::write(st.partial("a"), vec![9u8; 2000]).unwrap();
    let p = st
        .ensure("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(std::fs::read(p).unwrap(), data);
    assert_eq!(s.hits(), 1);
}

#[tokio::test]
async fn hash_mismatch_store_deletes_partial_itself() {
    // 校验失败的清除由 store 显式完成：用只读 partial 目录之外的断言无法区分，
    // 这里确认失败后 partial 与来源标记都不存在，且再次 ensure 重新下载而非死循环。
    let data = vec![1u8; 2000];
    let s = TestServer::start(vec![("/a.onnx", Route::Body(data))]).await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":2000,"sha256":"{}","urls":{{"modelscope":"{}"}}}}"#,
        "0".repeat(64),
        s.url("/a.onnx")
    ));
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    for round in 1..=2 {
        let e = st
            .ensure("a", &CancellationToken::new(), &noprog())
            .await
            .unwrap_err();
        assert_eq!(e.code(), "E_MODEL_HASH");
        assert!(!st.partial("a").exists());
        assert!(!st.partial_src("a").exists());
        assert_eq!(s.hits(), round, "每次都应重新下载");
    }
}

#[tokio::test]
async fn disk_precheck_does_not_count_bytes_already_in_partial() {
    let data = vec![6u8; 100];
    let s = TestServer::start(vec![("/a.onnx", Route::Body(data.clone()))]).await;
    let d = tempfile::tempdir().unwrap();
    let url = s.url("/a.onnx");
    let m = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":100,"sha256":"{}","urls":{{"modelscope":"{url}"}}}}"#,
        sha(&data)
    ));
    let st = store(m, d.path(), Arc::new(Tiny), false); // 只剩 10 字节
    std::fs::create_dir_all(d.path().join(".partial")).unwrap();
    std::fs::write(st.partial("a"), &data[..95]).unwrap();
    std::fs::write(st.partial_src("a"), &url).unwrap();
    st.ensure("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(std::fs::read(d.path().join("a.onnx")).unwrap(), data);
    // 没有 partial 时仍然拦住。
    let d2 = tempfile::tempdir().unwrap();
    let m2 = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":100,"sha256":"{}","urls":{{"modelscope":"{url}"}}}}"#,
        sha(&data)
    ));
    let st2 = store(m2, d2.path(), Arc::new(Tiny), false);
    assert!(matches!(
        st2.ensure("a", &CancellationToken::new(), &noprog())
            .await
            .unwrap_err(),
        ModelError::DiskFull { .. }
    ));
}

#[tokio::test]
async fn archive_check_compares_marker_sha() {
    let bytes = tar_bz2_bytes(&[("pkg/a", b"x")]);
    let s = TestServer::start(vec![("/pkg.tar.bz2", Route::Body(bytes.clone()))]).await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"p","name":"pkg","size_bytes":{},"sha256":"{}","urls":{{"modelscope":"{}"}}}}"#,
        bytes.len(),
        sha(&bytes),
        s.url("/pkg.tar.bz2")
    ));
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    st.ensure("p", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(st.check("p").await.unwrap(), ModelState::Ready);
    std::fs::write(st.marker("p"), "stale").unwrap();
    assert_eq!(st.check("p").await.unwrap(), ModelState::Corrupt);
}
