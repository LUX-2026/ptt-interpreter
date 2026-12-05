//! 05：推荐包其余成员按清单 `artifact.name` 的精确路径解析，不做目录前缀扫描。
//!
//! 外环用例：同一根下留有名字更长（字典序更大）的同前缀诱饵目录时，调用方给出的精确目录仍必须胜出。
//! 生产侧的精确目录由 `ModelRoots::resolve_member` + `artifact.name` 给出（见 app 单测）。
#![allow(clippy::expect_used)] // 集成测试文件：夹具失败即 panic

use std::path::{Path, PathBuf};

use ptt_asr::{SherpaModelDirs, SherpaModelPaths};

fn touch(p: &Path) {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).expect("fixture dir");
    }
    std::fs::write(p, b"x").expect("fixture file");
}

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("ptt-asr-exact-{}-{tag}", std::process::id()));
    // 允许丢弃：临时目录清理，失败不影响断言
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("temp root");
    root
}

fn complete_stream(dir: &Path) {
    for f in [
        "encoder.int8.onnx",
        "decoder.onnx",
        "joiner.int8.onnx",
        "tokens.txt",
        "bpe.model",
    ] {
        touch(&dir.join(f));
    }
}

fn complete_asr(dir: &Path) {
    touch(&dir.join("model.int8.onnx"));
    touch(&dir.join("tokens.txt"));
}

fn complete_punct(dir: &Path) {
    touch(&dir.join("model.int8.onnx"));
    touch(&dir.join("tokens.json"));
}

#[test]
fn exact_member_dirs_win_over_lexicographic_lookalikes() {
    let root = temp_root("decoy");
    let vad = root.join("silero_vad.onnx");
    touch(&vad);
    let asr = root.join("sherpa-onnx-sense-voice-exact");
    let stream = root.join("sherpa-onnx-x-asr-exact");
    let punct = root.join("sherpa-onnx-punct-exact");
    complete_asr(&asr);
    complete_stream(&stream);
    complete_punct(&punct);
    // 诱饵：同前缀且字典序更大；如果实现仍在扫目录，会选到这些目录。
    complete_asr(&root.join("sherpa-onnx-sense-voice-zzz"));
    complete_stream(&root.join("sherpa-onnx-x-asr-zzz"));
    complete_punct(&root.join("sherpa-onnx-punct-zzz"));

    let paths = SherpaModelPaths::from_dirs(SherpaModelDirs {
        vad: &vad,
        asr: &asr,
        asr_stream: Some(&stream),
        punct: Some(&punct),
    })
    .expect("exact members complete");

    assert_eq!(paths.vad_model, vad);
    assert_eq!(paths.sense_voice_model, asr.join("model.int8.onnx"));
    assert_eq!(
        paths.stream.as_ref().map(|s| s.encoder.clone()),
        Some(stream.join("encoder.int8.onnx"))
    );
    assert_eq!(
        paths.punct_model.as_deref(),
        Some(punct.join("model.int8.onnx").as_path())
    );
    // 允许丢弃：临时目录清理，失败不影响断言
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn punct_marker_files_are_both_required() {
    let root = temp_root("punct-markers");
    let vad = root.join("silero_vad.onnx");
    touch(&vad);
    let asr = root.join("sherpa-onnx-sense-voice-exact");
    complete_asr(&asr);
    let punct = root.join("sherpa-onnx-punct-exact");
    touch(&punct.join("model.int8.onnx"));

    let paths = SherpaModelPaths::from_dirs(SherpaModelDirs {
        vad: &vad,
        asr: &asr,
        asr_stream: None,
        punct: Some(&punct),
    })
    .expect("punct 是可选成员");
    assert!(paths.punct_model.is_none(), "缺 tokens.json 不算就绪");
    assert!(paths.optional_missing.contains(&"punct"));

    complete_punct(&punct);
    let paths = SherpaModelPaths::from_dirs(SherpaModelDirs {
        vad: &vad,
        asr: &asr,
        asr_stream: None,
        punct: Some(&punct),
    })
    .expect("punct 齐全");
    assert_eq!(
        paths.punct_model.as_deref(),
        Some(punct.join("model.int8.onnx").as_path())
    );
    // 允许丢弃：临时目录清理，失败不影响断言
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn absent_optional_members_are_reported_not_fatal() {
    let root = temp_root("optional");
    let vad = root.join("silero_vad.onnx");
    touch(&vad);
    let asr = root.join("sherpa-onnx-sense-voice-exact");
    complete_asr(&asr);

    let paths = SherpaModelPaths::from_dirs(SherpaModelDirs {
        vad: &vad,
        asr: &asr,
        asr_stream: None,
        punct: None,
    })
    .expect("mandatory members complete");

    assert!(paths.stream.is_none());
    assert!(paths.punct_model.is_none());
    assert_eq!(paths.optional_missing, vec!["asr_stream", "punct"]);
    // 允许丢弃：临时目录清理，失败不影响断言
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn missing_mandatory_members_stay_fatal_and_scan_nothing() {
    let root = temp_root("mandatory");
    let vad = root.join("silero_vad.onnx");
    let asr = root.join("sherpa-onnx-sense-voice-exact");
    complete_asr(&asr);

    assert!(
        SherpaModelPaths::from_dirs(SherpaModelDirs {
            vad: &vad,
            asr: &asr,
            asr_stream: None,
            punct: None,
        })
        .is_err(),
        "缺 vad 必须报错"
    );
    touch(&vad);
    // 根下有同前缀的可用目录也不算：只认调用方给出的精确 asr 目录。
    complete_asr(&root.join("sherpa-onnx-sense-voice-zzz"));
    let empty = root.join("sherpa-onnx-sense-voice-empty");
    std::fs::create_dir_all(&empty).expect("empty dir");
    assert!(
        SherpaModelPaths::from_dirs(SherpaModelDirs {
            vad: &vad,
            asr: &empty,
            asr_stream: None,
            punct: None,
        })
        .is_err(),
        "精确 asr 目录不完整时不得回退扫描"
    );
    // 允许丢弃：临时目录清理，失败不影响断言
    let _ = std::fs::remove_dir_all(&root);
}
