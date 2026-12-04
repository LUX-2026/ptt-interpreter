//! diar 单元测试。合成多说话人嵌入：高斯簇，固定种子的简单 LCG（不引入 rand）。
//! 这些测试只验证逻辑；默认阈值已由 T-0027 在 CAM++ 真实嵌入上标定（抽样、oracle 分段），真人实录复核见 git 历史。

use crate::*;

struct Lcg(u64);

impl Lcg {
    fn next_u32(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as u32
    }
    /// [0,1)
    fn unit(&mut self) -> f32 {
        self.next_u32() as f32 / 2_147_483_648.0
    }
    /// 近似标准正态（Irwin–Hall 12 项）。
    fn gauss(&mut self) -> f32 {
        (0..12).map(|_| self.unit()).sum::<f32>() - 6.0
    }
}

fn normalize(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    for x in &mut v {
        *x /= n;
    }
    v
}

fn rand_unit(r: &mut Lcg, dim: usize) -> Vec<f32> {
    normalize((0..dim).map(|_| r.gauss()).collect())
}

fn sample(r: &mut Lcg, center: &[f32], sigma: f32) -> Vec<f32> {
    center.iter().map(|c| c + sigma * r.gauss()).collect()
}

fn basis(dim: usize, i: usize) -> Vec<f32> {
    let mut v = vec![0.0; dim];
    v[i] = 1.0;
    v
}

/// 与 `u` 的余弦距离恰为 `d` 的向量（在 u、v 张成的平面内，u⊥v 且均为单位向量）。
fn at_distance(u: &[f32], v: &[f32], d: f32) -> Vec<f32> {
    let c = 1.0 - d;
    let s = (1.0 - c * c).sqrt();
    u.iter().zip(v).map(|(a, b)| c * a + s * b).collect()
}

fn centers(n: usize, dim: usize, seed: u64) -> Vec<Vec<f32>> {
    let mut r = Lcg(seed);
    (0..n).map(|_| rand_unit(&mut r, dim)).collect()
}

fn peer_id(a: &Assignment) -> SpeakerId {
    let Speaker::Peer(id) = a.speaker else {
        return SpeakerId::MAX; // 非 Peer：返回哨兵值，让后续断言失败
    };
    id
}

/// 交替喂 n 个说话人各 `per` 段（每段 3s），返回 (真实说话人, 归属簇)。
fn run_online(n: usize, per: usize, seed: u64) -> (IncrementalClusterer, Vec<(usize, SpeakerId)>) {
    let dim = 64;
    let cs = centers(n, dim, seed);
    let mut r = Lcg(seed ^ 0xABCD);
    let mut c = IncrementalClusterer::new(DiarConfig::default()).unwrap();
    let mut out = Vec::new();
    for _ in 0..per {
        for (t, center) in cs.iter().enumerate() {
            let s = sample(&mut r, center, 0.05);
            let a = c.assign(&s, 3.0).unwrap();
            out.push((t, peer_id(&a)));
        }
    }
    (c, out)
}

fn assert_pure(pairs: &[(usize, SpeakerId)], n: usize) {
    let mut map: Vec<Option<SpeakerId>> = vec![None; n];
    for (t, c) in pairs {
        match map[*t] {
            None => map[*t] = Some(*c),
            Some(prev) => assert_eq!(prev, *c, "说话人 {t} 被分到多个簇"),
        }
    }
    let mut ids: Vec<SpeakerId> = map.iter().map(|m| m.unwrap()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), n, "不同说话人被并到同一簇");
}

fn profile(id: u64, name: &str, e: Vec<f32>) -> NamedProfile {
    NamedProfile {
        id,
        name: name.to_string(),
        embedding: e,
    }
}

mod book;
mod clustering;
mod config;
mod diarizer;
mod naming_offline;
