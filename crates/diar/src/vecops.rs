//! 向量运算与定长嵌入环形缓冲。热路径（归属一条嵌入）只用预分配缓冲，不做堆分配。

use crate::error::DiarError;

/// 范数平方低于此值视为零向量（与具体模型尺度无关，只挡“全 0/近 0”）。
/// FluidAudio 用 `sumSquares > 0.01`，那是 WeSpeaker 嵌入尺度下的经验值，CAM++ 不通用，故不照搬。
const MIN_NORM_SQ: f32 = 1e-12;

pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

pub fn norm_sq(v: &[f32]) -> f32 {
    v.iter().map(|x| x * x).sum()
}

/// 校验：非空、全部有限、非零向量。
pub fn validate(v: &[f32]) -> Result<(), DiarError> {
    if v.is_empty() {
        return Err(DiarError::EmptyInput);
    }
    if v.iter().any(|x| !x.is_finite()) {
        return Err(DiarError::NonFinite);
    }
    let n = norm_sq(v);
    if !n.is_finite() {
        // 个别分量极大时平方溢出为 Inf：同样无法安全归一化。
        return Err(DiarError::NonFinite);
    }
    if n <= MIN_NORM_SQ {
        return Err(DiarError::ZeroNorm);
    }
    Ok(())
}

/// 原地 L2 归一化；零向量/非有限返回 `false` 且不改动。
pub fn normalize_in_place(v: &mut [f32]) -> bool {
    let n = norm_sq(v);
    if !n.is_finite() || n <= MIN_NORM_SQ {
        return false;
    }
    let inv = 1.0 / n.sqrt();
    for x in v.iter_mut() {
        *x *= inv;
    }
    true
}

/// 两个**已归一化**向量的余弦距离，夹到 [0, 2]。
pub fn unit_distance(a: &[f32], b: &[f32]) -> f32 {
    (1.0 - dot(a, b)).clamp(0.0, 2.0)
}

/// 任意（非零）向量的余弦距离；有一方为零/非有限返回 `None`。
pub fn cosine_distance(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.len() != b.len() {
        return None;
    }
    let (na, nb) = (norm_sq(a), norm_sq(b));
    if !na.is_finite() || !nb.is_finite() || na <= MIN_NORM_SQ || nb <= MIN_NORM_SQ {
        return None;
    }
    let d = 1.0 - dot(a, b) / (na.sqrt() * nb.sqrt());
    if d.is_finite() {
        Some(d.clamp(0.0, 2.0))
    } else {
        None
    }
}

/// 定长嵌入环形缓冲：容量与维度创建时一次分配，之后 `push` 不分配；满了覆盖最旧。
/// 每条带一个 `u64` 标签（簇内用递增序号表示“最近”，离线日志用句子 id）。
#[derive(Debug, Clone, PartialEq)]
pub struct EmbedRing {
    dim: usize,
    cap: usize,
    data: Vec<f32>,
    tags: Vec<u64>,
    head: usize,
    len: usize,
}

impl EmbedRing {
    pub fn new(dim: usize, cap: usize) -> Self {
        let cap = cap.max(1);
        Self {
            dim,
            cap,
            data: vec![0.0; dim * cap],
            tags: vec![0; cap],
            head: 0,
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn capacity(&self) -> usize {
        self.cap
    }

    /// 追加一条；`v.len()` 必须等于 `dim`，否则忽略（调用方已校验维度）。
    pub fn push(&mut self, v: &[f32], tag: u64) {
        if v.len() != self.dim {
            return;
        }
        let slot = if self.len < self.cap {
            let s = (self.head + self.len) % self.cap;
            self.len += 1;
            s
        } else {
            let s = self.head;
            self.head = (self.head + 1) % self.cap;
            s
        };
        let start = slot * self.dim;
        if let Some(dst) = self.data.get_mut(start..start + self.dim) {
            dst.copy_from_slice(v);
        }
        if let Some(t) = self.tags.get_mut(slot) {
            *t = tag;
        }
    }

    /// 按时间顺序（旧→新）取第 `i` 条。
    pub fn get(&self, i: usize) -> Option<(&[f32], u64)> {
        if i >= self.len {
            return None;
        }
        let slot = (self.head + i) % self.cap;
        let start = slot * self.dim;
        Some((
            self.data.get(start..start + self.dim)?,
            *self.tags.get(slot)?,
        ))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&[f32], u64)> {
        (0..self.len).filter_map(|i| self.get(i))
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    /// 全部条目的均值再归一化写入 `out`（`out.len()==dim`）。空或均值退化为零返回 `false`，`out` 不变。
    pub fn mean_unit_into(&self, out: &mut [f32]) -> bool {
        if self.is_empty() || out.len() != self.dim {
            return false;
        }
        let mut acc = vec![0.0f32; self.dim];
        for (v, _) in self.iter() {
            for (a, x) in acc.iter_mut().zip(v) {
                *a += *x;
            }
        }
        if normalize_in_place(&mut acc) {
            out.copy_from_slice(&acc);
            true
        } else {
            false
        }
    }
}
