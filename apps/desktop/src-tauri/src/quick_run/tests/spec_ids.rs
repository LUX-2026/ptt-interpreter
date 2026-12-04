//! 快捷操作：id 集合与 spec 一致。

use super::*;

// ───────────── id 集合与 spec 一致 ─────────────

/// 读取 spec/ipc.md（索引页）+ spec/ipc/*.md（全部分册，按文件名排序）拼成全文；
/// spec/ipc.md 已切成分册，测试不得只读索引页。读不到或不含锚点 `get_snapshot` 即 panic（防空串假通过）。
fn ipc_spec_all() -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../spec");
    let mut all = std::fs::read_to_string(root.join("ipc.md")).expect("读 spec/ipc.md");
    let mut parts: Vec<_> = std::fs::read_dir(root.join("ipc"))
        .expect("读 spec/ipc/ 目录")
        .map(|e| e.expect("目录项").path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    parts.sort();
    for p in parts {
        all.push_str(&std::fs::read_to_string(&p).expect("读分册"));
    }
    assert!(
        all.contains("get_snapshot"),
        "spec/ipc 合集缺锚点 get_snapshot（路径或分册读取有误）"
    );
    all
}

#[test]
fn quick_run_ids_match_spec() {
    let spec = ipc_spec_all();
    let line = spec
        .lines()
        .find(|l| l.starts_with("`quick_run` 的 `id`："))
        .expect("ipc.md 缺 quick_run 的 id 清单");
    // 只取“：”之后、第一个句号之前的清单；
    // 取反引号里的 token，展开 `a.b|c`（共享前缀）与 `<x|y|z>`；`builtin.*` 是对 `scene.<id>` 的括注。
    let list = line
        .split_once('：')
        .map(|(_, rest)| rest)
        .and_then(|rest| rest.split('。').next())
        .expect("清单格式");
    let mut expect: Vec<String> = Vec::new();
    for (i, tok) in list.split('`').enumerate() {
        if i % 2 == 0 || tok.contains('*') {
            continue;
        }
        if let (Some(a), Some(b)) = (tok.find('<'), tok.find('>')) {
            let inner = &tok[a + 1..b];
            if inner.contains('|') {
                for alt in inner.split('|') {
                    expect.push(format!("{}{}", &tok[..a], alt));
                }
            } else {
                expect.push(tok.to_string()); // scene.<id> / phrase.<id>
            }
            continue;
        }
        let parts: Vec<&str> = tok.split('|').collect();
        let prefix = parts[0].rsplit_once('.').map_or("", |(p, _)| p);
        expect.push(parts[0].to_string());
        for alt in &parts[1..] {
            expect.push(format!("{prefix}.{alt}"));
        }
    }
    let mut ours: Vec<String> = QUICK_IDS.iter().map(|s| (*s).to_string()).collect();
    ours.extend(SUBTITLE_SHOW.iter().map(|v| format!("subtitle.show.{v}")));
    ours.push("scene.<id>".into());
    ours.push("phrase.<id>".into());
    expect.sort();
    ours.sort();
    assert_eq!(
        ours, expect,
        "QUICK_IDS 必须与 spec/ipc.md 的 quick_run id 清单逐项一致"
    );
}
