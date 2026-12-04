//! 集成（slow）：HF 仓库目录型模型（列目录 → 逐文件下载校验 → 安装）。
mod common;

use common::test_server::{Route, TestServer};
use common::{manifest, noprog, store_dir, tree_json, TREE};
use ptt_models::store::UnlimitedDisk;
use ptt_models::{DownloadProgress, ModelState};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn hf_directory_downloads_every_file_verifies_and_installs_under_dir_name() {
    let cfg_json = br#"{"k":1}"#.to_vec();
    let weights = vec![9u8; 3000];
    let s = TestServer::start(vec![
        (
            TREE,
            Route::Body(tree_json(&[
                ("config.json", &cfg_json, false),
                ("sub/w.bin", &weights, true),
            ])),
        ),
        (
            "/org/repo/resolve/main/config.json",
            Route::Body(cfg_json.clone()),
        ),
        (
            "/org/repo/resolve/main/sub/w.bin",
            Route::Body(weights.clone()),
        ),
    ])
    .await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"q","name":"Qwen3-X (mlx)","sha256":"ab","urls":{{"modelscope":"{}"}}}}"#,
        s.url("/org/repo")
    ));
    let st = store_dir(m, d.path(), &[&s], Arc::new(UnlimitedDisk));
    assert_eq!(st.state("q").unwrap(), ModelState::Missing);
    let seen = Arc::new(Mutex::new(Vec::<u64>::new()));
    let seen2 = seen.clone();
    let p = st
        .ensure(
            "q",
            &CancellationToken::new(),
            &move |pr: DownloadProgress| {
                assert_eq!(pr.total, Some(7 + 3000));
                seen2.lock().unwrap().push(pr.downloaded);
            },
        )
        .await
        .unwrap();
    assert_eq!(p, d.path().join("Qwen3-X"));
    assert_eq!(std::fs::read(p.join("config.json")).unwrap(), cfg_json);
    assert_eq!(std::fs::read(p.join("sub/w.bin")).unwrap(), weights);
    assert_eq!(st.state("q").unwrap(), ModelState::Ready);
    assert!(
        !d.path().join(".partial/q.stage").exists(),
        "暂存目录应已改名"
    );
    let last = *seen.lock().unwrap().last().unwrap();
    assert_eq!(last, 7 + 3000, "进度累计到总量");
    let hits = s.hits();
    st.ensure("q", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(s.hits(), hits, "已就绪不再联网");
}

#[tokio::test]
async fn hf_directory_lfs_hash_mismatch_is_e_model_hash_and_installs_nothing() {
    let weights = vec![9u8; 500];
    let wrong = vec![8u8; 500]; // 列表按 weights 的哈希，服务器实际给 wrong
    let s = TestServer::start(vec![
        (TREE, Route::Body(tree_json(&[("w.bin", &weights, true)]))),
        ("/org/repo/resolve/main/w.bin", Route::Body(wrong)),
    ])
    .await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"q","name":"Q","sha256":"ab","urls":{{"modelscope":"{}"}}}}"#,
        s.url("/org/repo")
    ));
    let st = store_dir(m, d.path(), &[&s], Arc::new(UnlimitedDisk));
    let e = st
        .ensure("q", &CancellationToken::new(), &noprog())
        .await
        .unwrap_err();
    assert_eq!(e.code(), "E_MODEL_HASH");
    assert_eq!(st.state("q").unwrap(), ModelState::Missing);
    assert!(!d.path().join("Q").exists());
}

#[tokio::test]
async fn hf_directory_reuses_staged_files_across_mirrors_and_rejects_unsafe_paths() {
    let a = b"aaaa".to_vec();
    let b = vec![5u8; 800];
    let list = tree_json(&[("a.json", &a, false), ("b.bin", &b, true)]);
    // 镜像 1 只有 a.json（b.bin 会 404）；镜像 2 只有 b.bin（a.json 若被重取会 404）。
    let s1 = TestServer::start(vec![
        (TREE, Route::Body(list.clone())),
        ("/org/repo/resolve/main/a.json", Route::Body(a.clone())),
    ])
    .await;
    let s2 = TestServer::start(vec![
        (TREE, Route::Body(list)),
        ("/org/repo/resolve/main/b.bin", Route::Body(b.clone())),
    ])
    .await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"q","name":"Q","sha256":"ab","urls":{{"modelscope":"{}","github":"{}"}}}}"#,
        s1.url("/org/repo"),
        s2.url("/org/repo")
    ));
    let st = store_dir(m, d.path(), &[&s1, &s2], Arc::new(UnlimitedDisk));
    let p = st
        .ensure("q", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(std::fs::read(p.join("a.json")).unwrap(), a);
    assert_eq!(std::fs::read(p.join("b.bin")).unwrap(), b);

    let evil = TestServer::start(vec![(
        TREE,
        Route::Body(br#"[{"type":"file","path":"../x","size":1}]"#.to_vec()),
    )])
    .await;
    let d2 = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"q","name":"Q","sha256":"ab","urls":{{"modelscope":"{}"}}}}"#,
        evil.url("/org/repo")
    ));
    let st = store_dir(m, d2.path(), &[&evil], Arc::new(UnlimitedDisk));
    assert!(st
        .ensure("q", &CancellationToken::new(), &noprog())
        .await
        .is_err());
    assert!(!d2.path().join("x").exists());
}

#[tokio::test]
async fn hf_directory_encodes_file_names_in_urls() {
    let w = b"hello".to_vec();
    let s = TestServer::start(vec![
        (
            TREE,
            Route::Body(tree_json(&[("my dir/a b.bin", &w, true)])),
        ),
        (
            "/org/repo/resolve/main/my%20dir/a%20b.bin",
            Route::Body(w.clone()),
        ),
    ])
    .await;
    let d = tempfile::tempdir().unwrap();
    let m = manifest(&format!(
        r#"{{"id":"q","name":"Q","sha256":"ab","urls":{{"modelscope":"{}"}}}}"#,
        s.url("/org/repo")
    ));
    let st = store_dir(m, d.path(), &[&s], Arc::new(UnlimitedDisk));
    let p = st
        .ensure("q", &CancellationToken::new(), &noprog())
        .await
        .unwrap();
    assert_eq!(std::fs::read(p.join("my dir/a b.bin")).unwrap(), w);
}
