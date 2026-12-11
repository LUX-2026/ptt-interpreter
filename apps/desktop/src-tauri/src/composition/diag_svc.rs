//! 诊断包装配（纯逻辑 + 文件写入；不含 Tauri 类型）：把“已采集的事实”装成 `诊断摘要.md` + 脱敏数据文件，打成一个 zip。
//!
//! 采集（权限/设备/模型/窗口…，需要 Tauri/平台）在 `ipc_diag.rs`；这里只吃 [`Collected`]，所以能用真实数据结构做隐私红线测试。
//! 包内文件（全部过 `ptt_core::diagnostics::report::scrub_line` 或白名单结构）：
//! - `诊断摘要.md`：顶部结论/疑似问题，其后全部事实、延迟分位、错误时间线、管线事件时序、崩溃记录；
//! - `bundle.json`：既有白名单诊断包（版本、设备/档位摘要、错误码计数、剥除密钥/热词/背景的配置、日志计数）；
//! - `日志.txt`：最近至多 [`LOG_LINES_MAX`] 行日志（本就只含字段白名单，这里再脱敏一遍并抹掉用户名路径），最旧在前；
//! - `体检结论.json`：同摘要顶部的结构化版本（给脚本/AI 读）。

use std::io::Write as _;
use std::path::{Path, PathBuf};

use ptt_core::diagnostics::report::{
    assess_digest, count_dropped, digest_logs, overall, render_markdown, scrub_line, Finding,
    Level, Report, Section,
};
use ptt_core::diagnostics::DiagnosticBundle;
use serde_json::Value;

use super::privacy_svc::DIAG_DIR;
use crate::dto::PackPlanDto;

/// 包内日志最多行数。
pub const LOG_LINES_MAX: usize = 1500;
/// 诊断目录里最多保留几个 zip（旧的导出时顺手清掉，避免无限堆积）。
pub const KEEP_ZIPS: usize = 5;

/// 采集结果（均为枚举/数字/受控白话；日志行是已过白名单的 tracing JSON 行）。
pub struct Collected {
    pub generated_at: String,
    pub app_version: String,
    /// 采集侧产出的结论（权限/虚拟麦/模型/窗口/自检…）；日志类结论由 [`assemble`] 追加。
    pub findings: Vec<Finding>,
    pub sections: Vec<Section>,
    pub bundle: DiagnosticBundle,
    /// 原始配置（只用来数“被省略的内容有几条”，原文绝不写出）。
    pub config: Value,
    /// 日志行，**最新在前**（`logging::read_recent_lines` 的顺序）。
    pub log_lines_newest_first: Vec<String>,
    /// 包型 / 计划 / 每槽来源（验收 41）；只给界面与导出结果，不写入包内文件。
    pub pack_plan: Option<PackPlanDto>,
}

/// 装配产物。
pub struct Package {
    pub overall: Level,
    pub findings: Vec<Finding>,
    pub summary_md: String,
    /// 包型 / 计划 / 每槽来源（验收 41）；只给界面与导出结果，不写入包内文件。
    pub pack_plan: Option<PackPlanDto>,
    /// （包内文件名，内容）。
    pub files: Vec<(String, Vec<u8>)>,
}

/// 装配：日志摘要 → 结论 → 摘要 Markdown → 各文件。
pub fn assemble(c: Collected) -> Package {
    let pack_plan = c.pack_plan;
    let mut chrono_lines = c.log_lines_newest_first;
    chrono_lines.truncate(LOG_LINES_MAX);
    chrono_lines.reverse();
    let digest = digest_logs(&chrono_lines);
    let mut findings = c.findings;
    findings.extend(assess_digest(&digest));
    // 出口兜底：结论文案（界面、摘要、体检结论.json 三处共用）统一再抹一遍。
    for f in &mut findings {
        f.title = scrub_line(&f.title);
        f.detail = scrub_line(&f.detail);
        f.next = f.next.as_deref().map(scrub_line);
    }
    findings.sort_by_key(|f| match f.level {
        Level::Bad => 0,
        Level::Warn => 1,
        Level::Unknown => 2,
        Level::Ok => 3,
    });
    let dropped = count_dropped(&c.config);
    let summary_md = render_markdown(&Report {
        generated_at: &c.generated_at,
        app_version: &c.app_version,
        findings: &findings,
        sections: &c.sections,
        digest: &digest,
        dropped: &dropped,
    });
    let logs: String = chrono_lines
        .iter()
        .map(|l| scrub_line(l))
        .collect::<Vec<_>>()
        .join("\n");
    let findings_json = serde_json::to_string_pretty(&findings).unwrap_or_else(|_| "[]".into());
    let files = vec![
        ("诊断摘要.md".to_string(), summary_md.clone().into_bytes()),
        ("bundle.json".to_string(), c.bundle.to_json().into_bytes()),
        ("日志.txt".to_string(), logs.into_bytes()),
        ("体检结论.json".to_string(), findings_json.into_bytes()),
    ];
    Package {
        overall: overall(&findings),
        findings,
        summary_md,
        pack_plan,
        files,
    }
}

/// 导出目标：优先用户好找的“下载”文件夹；拿不到/不可写时回落到数据目录 `diagnostics/`（私有，只留最近 [`KEEP_ZIPS`] 个）。
/// 返回 `(目录, 是否是回落目录)`。
pub fn pick_export_dir(downloads: Option<PathBuf>, data_dir: &Path) -> (PathBuf, bool) {
    if let Some(d) = downloads {
        if d.is_dir() && !std::fs::metadata(&d).is_ok_and(|m| m.permissions().readonly()) {
            return (d, false);
        }
    }
    (data_dir.join(DIAG_DIR), true)
}

/// 写 zip 到 `dir`（0600、原子：先写临时文件再改名）。文件名带版本与时间：`同传箱诊断包-v<版本>-<时间>.zip`。
/// `prune` = 顺手清掉超出 [`KEEP_ZIPS`] 的旧包（只对回落的私有目录做，绝不删用户“下载”里的文件）。返回路径。
pub fn write_zip(
    dir: &Path,
    files: &[(String, Vec<u8>)],
    version: &str,
    stamp: &str,
    prune: bool,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    if prune {
        ptt_platform::fs_perm::create_private_dir_all(dir)?;
    }
    let name = format!("同传箱诊断包-v{version}-{stamp}.zip");
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (n, data) in files {
            zw.start_file(n.as_str(), opts).map_err(zip_err)?;
            zw.write_all(data)?;
        }
        zw.finish().map_err(zip_err)?;
    }
    let path = dir.join(&name);
    ptt_platform::fs_perm::write_atomic_private(&path, buf.get_ref())?;
    if prune {
        prune_old(dir, KEEP_ZIPS);
    }
    Ok(path)
}

fn zip_err(e: zip::result::ZipError) -> std::io::Error {
    std::io::Error::other(format!("zip:{e}"))
}

/// 只保留名字最大的（时间戳最新的）`keep` 个本功能产出的 zip；失败不影响导出。
fn prune_old(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut zips: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("同传箱诊断包-") && n.ends_with(".zip"))
        })
        .collect();
    zips.sort();
    let extra = zips.len().saturating_sub(keep);
    for p in zips.into_iter().take(extra) {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests;
