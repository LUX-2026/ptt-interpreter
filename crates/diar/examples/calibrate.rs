//! T-0027 阈值标定：读 `scripts/py/eval_d19.py diar-dump` 导出的 CAM++ 嵌入（真实会议标注片段），
//! 用本 crate 的**真实算法**（`IncrementalClusterer`、`average_linkage`）扫参，输出每个配置每场会议
//! 的聚类标签，由 `eval_d19.py diar-score` 打分（DER/纯度/人数误差）。不依赖 sherpa、不联网。
//!
//! 用法（仓库根目录）：
//!   cargo run --release -p ptt-diar --example calibrate -- <嵌入目录> online  [--max-overlap 0.1] > online.tsv
//!   cargo run --release -p ptt-diar --example calibrate -- <嵌入目录> offline [--max-overlap 0.1] > offline.tsv
//! （命名回填的同人/异人相似度分布在 Python 侧 `eval_d19.py diar-naming`。）
//! 输入每行：`序号\t开始\t结束\t说话人\t重叠比\t192 个浮点`；输出每行：`配置\t会议\t逗号分隔的标签`（-1 = 无标签）。
//! 失败时报错并退出码 1；嵌入目录缺失先跑 `python -I scripts/py/eval_d19.py diar-dump`。

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::io::{self, Write};

use ptt_diar::{average_linkage, DiarConfig, DiarLevel, IncrementalClusterer, Speaker};

struct Row {
    secs: f32,
    v: Vec<f32>,
}

type Res<T> = Result<T, Box<dyn Error>>;

fn load(path: &std::path::Path, max_overlap: f32) -> Res<Vec<Row>> {
    let mut rows = Vec::new();
    for line in fs::read_to_string(path)?.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() < 6 {
            continue;
        }
        let overlap: f32 = p[4].parse()?;
        if overlap > max_overlap {
            continue;
        }
        let (s, e): (f32, f32) = (p[1].parse()?, p[2].parse()?);
        let v = p[5]
            .split_whitespace()
            .map(str::parse::<f32>)
            .collect::<Result<Vec<_>, _>>()?;
        rows.push(Row { secs: e - s, v });
    }
    Ok(rows)
}

fn normalized(v: &[f32]) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-12);
    v.iter().map(|x| x / n).collect()
}

/// 在线聚类（+ 可选周期性自动合并，模拟 `Diarizer::auto_merge`，每 15 段检查一次）。返回每段最终标签。
fn run_online(rows: &[Row], cfg: DiarConfig, merge_every: usize) -> Res<Vec<i64>> {
    let mut cl = IncrementalClusterer::new(cfg)?;
    let mut raw: Vec<i64> = Vec::with_capacity(rows.len());
    let mut merged: BTreeMap<u32, u32> = BTreeMap::new();
    for (i, r) in rows.iter().enumerate() {
        let a = cl.assign(&r.v, r.secs)?;
        raw.push(match a.speaker {
            Speaker::Peer(id) => i64::from(id),
            _ => -1,
        });
        if (i + 1) % merge_every == 0 {
            while let Some((from, into, _)) = cl.mergeable_pairs().into_iter().next() {
                cl.merge(from, into)?;
                merged.insert(from, into);
            }
        }
    }
    Ok(raw
        .into_iter()
        .map(|mut l| {
            while l >= 0 {
                match u32::try_from(l).ok().and_then(|k| merged.get(&k)) {
                    Some(n) => l = i64::from(*n),
                    None => break,
                }
            }
            l
        })
        .collect())
}

fn frange(lo: f32, hi: f32, step: f32) -> Vec<f32> {
    let n = ((hi - lo) / step).round() as i32;
    (0..=n).map(|i| lo + step * i as f32).collect()
}

fn join(l: &[i64]) -> String {
    l.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
}

fn main() -> Res<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (dir, mode) = match (args.first(), args.get(1)) {
        (Some(d), Some(m)) => (d.clone(), m.clone()),
        _ => return Err("用法：calibrate <嵌入目录> online|offline [--max-overlap X]".into()),
    };
    let max_overlap: f32 = match args.iter().position(|a| a == "--max-overlap") {
        Some(i) => args.get(i + 1).ok_or("--max-overlap 缺值")?.parse()?,
        None => 0.1,
    };
    let mut files: Vec<_> = fs::read_dir(&dir)
        .map_err(|e| {
            format!("读不了 {dir}：{e}。下一步：python -I scripts/py/eval_d19.py diar-dump")
        })?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "tsv"))
        .collect();
    files.sort();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    for f in &files {
        let sid = f
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("坏文件名")?
            .to_string();
        let rows = load(f, max_overlap)?;
        if rows.len() < 4 {
            continue;
        }
        match mode.as_str() {
            "online" => {
                // 归属距离 × 更新距离偏移 × 新说话人最短时长 × 质心保留 × 自动合并距离（0=关）；最短更新时长固定 2.0s
                // （首轮扫 1.0/2.0 几乎无差别）。
                for assign in frange(0.30, 0.90, 0.05) {
                    for off in [0.10f32, 0.20, 0.30, 0.0] {
                        for min_new in [1.0f32, 2.0, 3.0, 4.0] {
                            for keep in [0.8f32, 0.9, 0.95] {
                                for merge in [0.0f32, 0.30, 0.40] {
                                    let mut cfg = DiarConfig::for_level(DiarLevel::High);
                                    cfg.assign_distance = assign;
                                    cfg.update_distance = (assign - off).max(0.0);
                                    cfg.min_new_speaker_secs = min_new;
                                    cfg.centroid_keep = keep;
                                    cfg.merge_distance = merge;
                                    let labels = run_online(&rows, cfg, 15)?;
                                    writeln!(
                                        out,
                                        "on a={assign:.2} uoff={off:.2} mn={min_new:.1} k={keep:.2} m={merge:.2}\t{sid}\t{}",
                                        join(&labels)
                                    )?;
                                }
                            }
                        }
                    }
                }
            }
            "offline" => {
                if rows.len() > ptt_diar::MAX_OFFLINE_POINTS {
                    eprintln!("跳过 {sid}：{} 段 > 离线点数上限", rows.len());
                    continue;
                }
                let dim = rows.first().map_or(0, |r| r.v.len());
                let points: Vec<f32> = rows.iter().flat_map(|r| normalized(&r.v)).collect();
                for cut in frange(0.30, 0.90, 0.05) {
                    for max_k in [8usize, 16, 64] {
                        let labels: Vec<i64> = average_linkage(&points, dim, cut, max_k)?
                            .into_iter()
                            .map(|l| l as i64)
                            .collect();
                        writeln!(
                            out,
                            "off cut={cut:.2} max={max_k}\t{sid}\t{}",
                            join(&labels)
                        )?;
                    }
                }
            }
            _ => return Err(format!("未知模式 {mode}").into()),
        }
    }
    out.flush()?;
    Ok(())
}
