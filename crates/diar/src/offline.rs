//! 会后/周期离线回填的聚类。
//!
//! 层次聚类用成熟库 `kodama`（平均链接 UPGMA，nn-chain，O(n²) 时间与内存）计算树状图，本模块只负责
//! 校验输入、按 `cut_distance`/`max_clusters` 规则切树并编号。内存为 n(n-1)/2 个 f32 的压缩距离矩阵，
//! 点数上限 `MAX_OFFLINE_POINTS` 仍保留（超出报错，调用方按簇抽样后再调用）。
//! 后续可换 sherpa-onnx fast-clustering（见后续评估与 spec/prompts-and-clustering.md §3）。

use crate::error::DiarError;
use crate::vecops;

/// 离线聚类点数上限（压缩距离矩阵约 n²/2 个 f32，1024 点 ≈ 2MB）。
pub const MAX_OFFLINE_POINTS: usize = 1024;

/// 平均链接层次聚类（`kodama::Method::Average`）。
///
/// - `points`：`n × dim` 平铺，**每行须已 L2 归一化**（调用方负责）。
/// - 合并直到最小簇间距离 `> cut_distance` **且** 簇数 `<= max_clusters`。
/// - 返回每个点的标签 `0..k`，按首次出现顺序编号（稳定、可复现）。
pub fn average_linkage(
    points: &[f32],
    dim: usize,
    cut_distance: f32,
    max_clusters: usize,
) -> Result<Vec<usize>, DiarError> {
    if dim == 0 {
        return Err(DiarError::InvalidConfig("dim"));
    }
    if !cut_distance.is_finite() || max_clusters == 0 {
        return Err(DiarError::InvalidConfig("offline_cut_distance"));
    }
    if !points.len().is_multiple_of(dim) {
        return Err(DiarError::DimMismatch {
            expected: dim,
            got: points.len() % dim,
        });
    }
    if points.iter().any(|x| !x.is_finite()) {
        return Err(DiarError::NonFinite);
    }
    let n = points.len() / dim;
    if n == 0 {
        return Ok(Vec::new());
    }
    if n > MAX_OFFLINE_POINTS {
        return Err(DiarError::TooManyPoints {
            max: MAX_OFFLINE_POINTS,
            got: n,
        });
    }
    if n == 1 {
        return Ok(vec![0]);
    }
    let row = |i: usize| points.get(i * dim..(i + 1) * dim).unwrap_or(&[]);

    // 压缩（上三角按行）距离矩阵，kodama 要求。
    let mut cond: Vec<f32> = Vec::with_capacity(n * (n - 1) / 2);
    for i in 0..n {
        for j in (i + 1)..n {
            cond.push(vecops::unit_distance(row(i), row(j)));
        }
    }
    let dend = kodama::linkage(&mut cond, n, kodama::Method::Average);

    // 按树状图自底向上重放合并：与“合并直到最小簇间距离 > cut 且簇数 <= max”等价。
    // 观测点 0..n；第 s 步产生的新簇编号 n+s。用并查集（父指针）记录归属。
    let mut parent: Vec<usize> = (0..(2 * n - 1)).collect();
    let mut count = n;
    for (s, step) in dend.steps().iter().enumerate() {
        if step.dissimilarity > cut_distance && count <= max_clusters {
            break;
        }
        let new = n + s;
        for c in [step.cluster1, step.cluster2] {
            if let Some(p) = parent.get_mut(c) {
                *p = new;
            }
        }
        count -= 1;
    }
    let root_of = |mut x: usize| {
        while let Some(&p) = parent.get(x) {
            if p == x {
                break;
            }
            x = p;
        }
        x
    };

    // 压缩标签：按首次出现顺序编号。
    let mut map: Vec<(usize, usize)> = Vec::new();
    let mut labels = Vec::with_capacity(n);
    for i in 0..n {
        let r = root_of(i);
        let l = match map.iter().find(|(k, _)| *k == r) {
            Some((_, l)) => *l,
            None => {
                map.push((r, map.len()));
                map.len() - 1
            }
        };
        labels.push(l);
    }
    Ok(labels)
}
