//! 构建信息注入（spec/ipc/04-settings-subpages.md）：编译期写入 git sha 与 UTC 构建时间，
//! 由 `build_info` 模块读取。拿不到 git 时 sha 为 `"unknown"`；`SOURCE_DATE_EPOCH` 可复现构建。

#[path = "src/build_info_logic.rs"]
mod build_info_logic;

use std::process::Command;

fn main() {
    // 只取短 sha；无 .git、无 git 命令或命令失败都回落 "unknown"。
    let sha = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    println!(
        "cargo:rustc-env=PTT_GIT_SHA={}",
        build_info_logic::sha_or_unknown(sha.as_deref())
    );

    let now_secs = jiff::Timestamp::now().as_second();
    let source_date_epoch = std::env::var("SOURCE_DATE_EPOCH").ok();
    println!(
        "cargo:rustc-env=PTT_BUILT_AT={}",
        build_info_logic::built_at(source_date_epoch.as_deref(), now_secs)
    );

    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    ensure_system_mt_helper();
    tauri_build::build()
}

/// Tauri externalBin 要求 `binaries/system-mt-helper-<triple>` 在构建时存在。
/// 缺失时用 swiftc 现编（幂等）；发布由 scripts/build-dmg.sh 显式重编，这里只兜底开发/CI。
fn ensure_system_mt_helper() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("apple-darwin") {
        return;
    }
    println!("cargo:rerun-if-changed=system-mt-helper/main.swift");
    let manifest =
        std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let dir = manifest.join("binaries");
    let out = dir.join(format!("system-mt-helper-{target}"));
    if out.is_file() {
        return;
    }
    let arch = if target.starts_with("x86_64") {
        "x86_64-apple-macos15.0"
    } else {
        "arm64-apple-macos15.0"
    };
    let _ = std::fs::create_dir_all(&dir);
    let status = Command::new("xcrun")
        .args(["swiftc", "-O", "-target", arch, "-o"])
        .arg(&out)
        .arg(manifest.join("system-mt-helper/main.swift"))
        .status();
    match status {
        Ok(s) if s.success() => {}
        _ => println!(
            "cargo:warning=system-mt-helper 编译失败；打包前运行 scripts/build-system-mt-helper.sh"
        ),
    }
}
