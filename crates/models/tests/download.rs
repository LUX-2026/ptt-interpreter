//! 集成（slow）：store 经本地 HTTP 服务器的下载、镜像回退/轮换、安装标记与卸载。
mod common;

use common::test_server::{Route, TestServer};
use common::{manifest, noprog, sha, store};
use ptt_models::store::UnlimitedDisk;
use ptt_models::{EnsureOpts, ModelState};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn ensure_downloads_verifies_and_is_idempotent() {
    let data = vec![7u8; 5000];
    let s = TestServer::start(vec![("/a.onnx", Route::Body(data.clone()))]).await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":5000,"sha256":"{}","urls":{{"modelscope":"{}"}}}}"#,
        sha(&data),
        s.url("/a.onnx")
    ));
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    assert_eq!(st.state("a").unwrap(), ModelState::Missing);
    let p = st
        .ensure("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), data);
    assert_eq!(st.state("a").unwrap(), ModelState::Ready);
    let hits = s.hits();
    st.ensure("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(s.hits(), hits, "已就绪不应再请求网络");
}

#[tokio::test]
async fn falls_back_to_next_mirror() {
    let data = vec![1u8; 2000];
    let s = TestServer::start(vec![("/ok.onnx", Route::Body(data.clone()))]).await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":2000,"sha256":"{}","urls":{{"modelscope":"{}","github":"{}"}}}}"#,
        sha(&data),
        s.url("/bad.onnx"),
        s.url("/ok.onnx")
    ));
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    assert!(st
        .ensure("a", &CancellationToken::new(), &noprog())
        .await
        .is_ok());
}

#[tokio::test]
async fn mixed_hash_and_network_failures_report_aggregated_error() {
    let data = vec![1u8; 2000];
    let s = TestServer::start(vec![("/a.onnx", Route::Body(data))]).await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":2000,"sha256":"{}","urls":{{"modelscope":"{}","github":"{}"}}}}"#,
        "0".repeat(64),
        s.url("/a.onnx"),
        s.url("/missing.onnx")
    ));
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    let e = st
        .ensure("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap_err();
    let msg = e.to_string();
    assert_ne!(e.code(), "E_MODEL_HASH", "{msg}");
    assert!(msg.contains("校验失败") && msg.contains("github"), "{msg}");
}

#[tokio::test]
async fn all_mirrors_null_is_bundled_only_e_dl_fail() {
    let d = tempfile::tempdir().unwrap();
    let m = manifest(r#"{"id":"a","name":"a","sha256":"ab","urls":{"github":null}}"#);
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    let e = st
        .ensure("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap_err();
    assert_eq!(e.code(), "E_DL_FAIL");
}

#[tokio::test]
async fn null_sha_refused_unless_allowed() {
    let data = vec![3u8; 100];
    let s = TestServer::start(vec![("/a.onnx", Route::Body(data))]).await;
    let d = tempfile::tempdir().unwrap();
    let e = format!(
        r#"{{"id":"a","name":"a","size_bytes":100,"sha256":null,"urls":{{"modelscope":"{}"}}}}"#,
        s.url("/a.onnx")
    );
    let st = store(manifest(&e), d.path(), Arc::new(UnlimitedDisk), false);
    assert!(st
        .ensure("a", &CancellationToken::new(), &noprog())
        .await
        .is_err());
    let st = store(manifest(&e), d.path(), Arc::new(UnlimitedDisk), true);
    assert!(st
        .ensure("a", &CancellationToken::new(), &noprog())
        .await
        .is_ok());
}

#[tokio::test]
async fn arch_gate_blocks_install() {
    let d = tempfile::tempdir().unwrap();
    let m = manifest(
        r#"{"id":"a","name":"a","sha256":"ab","requires_arch":"x86_64","urls":{"github":"http://127.0.0.1:1/a"}}"#,
    );
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    assert!(st
        .ensure("a", &CancellationToken::new(), &noprog())
        .await
        .is_err());
}

#[tokio::test]
async fn mirror_switch_does_not_resume_across_mirrors() {
    let data = vec![4u8; 10_000];
    let s = TestServer::start(vec![
        ("/bad.onnx", Route::Truncate(data.clone(), 3000)),
        ("/ok.onnx", Route::Body(data.clone())),
    ])
    .await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":10000,"sha256":"{}","urls":{{"modelscope":"{}","github":"{}"}}}}"#,
        sha(&data),
        s.url("/bad.onnx"),
        s.url("/ok.onnx")
    ));
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    let p = st
        .ensure("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(std::fs::read(p).unwrap(), data);
    assert_eq!(s.range_requests(), 0, "切换镜像不得带 Range 续传");
}

#[tokio::test]
async fn rotate_puts_the_next_mirror_first_and_reports_each_source() {
    let data = vec![4u8; 600];
    let s = TestServer::start(vec![
        ("/a.onnx", Route::Body(data.clone())),
        ("/b.onnx", Route::Body(data.clone())),
    ])
    .await;
    let m = |dir: &Path| {
        store(
            manifest(&format!(
                r#"{{"id":"a","name":"a","size_bytes":600,"sha256":"{}","urls":{{"modelscope":"{}","github":"{}"}}}}"#,
                sha(&data),
                s.url("/a.onnx"),
                s.url("/b.onnx")
            )),
            dir,
            Arc::new(UnlimitedDisk),
            false,
        )
    };
    let tried = Mutex::new(Vec::<String>::new());
    let cb = |m: &str| tried.lock().unwrap().push(m.to_string());
    let d = tempfile::tempdir().unwrap();
    m(d.path())
        .ensure_opts(
            "a",
            &CancellationToken::new(),
            &noprog(),
            &EnsureOpts {
                rotate: 1,
                on_source: Some(&cb),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        *tried.lock().unwrap(),
        vec!["github"],
        "换镜像后先试第二个源，成功即停"
    );
    tried.lock().unwrap().clear();
    let d = tempfile::tempdir().unwrap();
    m(d.path())
        .ensure_opts(
            "a",
            &CancellationToken::new(),
            &noprog(),
            &EnsureOpts {
                rotate: 0,
                on_source: Some(&cb),
            },
        )
        .await
        .unwrap();
    assert_eq!(*tried.lock().unwrap(), vec!["modelscope"]);
}

#[tokio::test]
async fn uninstall_removes_file_dir_marker_and_leftovers_but_not_neighbours() {
    let data = vec![3u8; 64];
    let s = TestServer::start(vec![("/a.onnx", Route::Body(data.clone()))]).await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":64,"sha256":"{}","urls":{{"modelscope":"{}"}}}},
               {{"id":"p","name":"pkg","sha256":"ab","urls":{{"modelscope":"http://127.0.0.1:1/pkg.tar.bz2"}}}}"#,
        sha(&data),
        s.url("/a.onnx")
    ));
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    st.ensure("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    std::fs::write(d.path().join("keep.bin"), b"k").unwrap();
    std::fs::create_dir_all(d.path().join("pkg/sub")).unwrap();
    std::fs::write(d.path().join("pkg/sub/w"), b"w").unwrap();
    st.mark_installed("p").unwrap();
    st.uninstall("a").unwrap();
    assert!(!d.path().join("a.onnx").exists());
    assert_eq!(st.state("a").unwrap(), ModelState::Missing);
    st.uninstall("p").unwrap();
    assert!(!d.path().join("pkg").exists());
    assert!(d.path().join("keep.bin").exists(), "不得动别的模型/文件");
    st.uninstall("p").unwrap(); // 重复卸载不报错
    assert!(st.uninstall("zzz").is_err());
    // 清单名带路径分隔：拒绝执行，宿主目录不受影响。
    let evil = manifest(
        r#"{"id":"x","name":"../escape","sha256":"ab","urls":{"modelscope":"http://127.0.0.1:1/p.tar.bz2"}}"#,
    );
    let st = store(evil, d.path(), Arc::new(UnlimitedDisk), false);
    assert!(st.uninstall("x").is_err());
    assert!(d.path().join("keep.bin").exists());
}

#[tokio::test]
async fn mark_installed_lets_a_preexisting_file_count_as_ready_without_network() {
    let data = vec![2u8; 100];
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.onnx"), &data).unwrap();
    let m = manifest(&format!(
        r#"{{"id":"a","name":"a","size_bytes":100,"sha256":"{}","urls":{{"modelscope":"http://127.0.0.1:1/a.onnx"}}}}"#,
        sha(&data)
    ));
    let st = store(m, d.path(), Arc::new(UnlimitedDisk), false);
    assert_eq!(
        st.state("a").unwrap(),
        ModelState::Missing,
        "没有标记视为缺失"
    );
    st.mark_installed("a").unwrap();
    assert_eq!(st.state("a").unwrap(), ModelState::Ready);
    assert_eq!(st.check("a").await.unwrap(), ModelState::Ready);
    st.ensure("a", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert!(st.mark_installed("zzz").is_err());
}
