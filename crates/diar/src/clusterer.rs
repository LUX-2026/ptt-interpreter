//! 在线增量聚类（移植 FluidAudio SpeakerManager / diart 的逻辑，纯 Rust，无依赖）。
//!
//! 流程（每段语音一条嵌入 + 时长）：L2 归一化 → 找最近质心（余弦距离）→
//! - 距离 `< assign_distance`：归入该簇；若距离 `< update_distance` 且时长 `>= min_update_secs`，
//!   才用 EMA 更新质心并记入原始嵌入环（质心漂移保护）；
//! - 否则若时长 `>= min_new_speaker_secs`：新开簇（已达人数上限则强制归入最近簇并标不确定）；
//! - 否则（太短）：沿用上一说话人并标不确定，无上一个则 Unknown。
//!
//! 每簇保留最近 `raw_keep`（50）条原始嵌入；合并时用两簇原始嵌入重算质心，不用 EMA 的近似值。
//! 阈值初值均来自 FluidAudio（WeSpeaker 尺度），**待 T-0027 在 CAM++ 上标定**。
//! 热路径（`assign`）只用预分配缓冲；建簇/合并会分配，属低频操作。

use crate::config::DiarConfig;
use crate::error::DiarError;
use crate::vecops::{self, EmbedRing};

/// 簇 id：单调递增、永不复用；展示标签 `spk{id}`。
pub type SpeakerId = u32;

/// 说话人归属。“我”来自麦克风链路，不参与聚类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Speaker {
    Me,
    Peer(SpeakerId),
    Unknown,
}

/// 本次归属是怎么得出的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignKind {
    /// 归入已有簇，质心未动。
    Matched,
    /// 归入已有簇，并更新了质心。
    Updated,
    /// 新开簇。
    Created,
    /// 已达人数上限，强制归入最近簇。
    CapForced,
    /// 太短，沿用上一说话人（或 Unknown）。
    Carried,
    /// 空片段，未处理。
    Skipped,
    /// 嵌入提取失败，沿用上一说话人。
    ExtractFailed,
    /// 仅区分我/对方（low 档或已降级）。
    PeerOnly,
    /// 麦克风链路的“我”，不参与聚类。
    Mine,
    /// 说话人区分关闭。
    Disabled,
}

/// 一次归属的输出。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Assignment {
    pub speaker: Speaker,
    /// 置信度 [0,1]（启发式，**未标定**）：归入=`1 - d/assign_distance`；新簇=`min(d/assign, 2)/2`（首个簇 1.0）。
    pub confidence: f32,
    /// 到最近质心的余弦距离；无簇可比时为 `f32::INFINITY`。
    pub distance: f32,
    pub kind: AssignKind,
    /// 界面应标 `?`：灰区归属（距离 ≥ update_distance）、人数上限强制、太短沿用、提取失败。
    pub uncertain: bool,
}

impl Assignment {
    pub(crate) fn simple(speaker: Speaker, kind: AssignKind, uncertain: bool) -> Self {
        Self {
            speaker,
            confidence: if uncertain { 0.0 } else { 1.0 },
            distance: f32::INFINITY,
            kind,
            uncertain,
        }
    }
}

/// 一个说话人簇。
#[derive(Debug, Clone, PartialEq)]
pub struct Cluster {
    id: SpeakerId,
    centroid: Vec<f32>,
    raw: EmbedRing,
    secs: f32,
    updates: u32,
}

impl Cluster {
    fn new(id: SpeakerId, emb: &[f32], raw_keep: usize, secs: f32, seq: u64) -> Self {
        let mut raw = EmbedRing::new(emb.len(), raw_keep);
        raw.push(emb, seq);
        Self {
            id,
            centroid: emb.to_vec(),
            raw,
            secs,
            updates: 1,
        }
    }

    pub fn id(&self) -> SpeakerId {
        self.id
    }
    pub fn centroid(&self) -> &[f32] {
        &self.centroid
    }
    /// 已保留的原始嵌入条数（≤ `raw_keep`）。
    pub fn raw_len(&self) -> usize {
        self.raw.len()
    }
    /// 累计语音时长（秒）。
    pub fn secs(&self) -> f32 {
        self.secs
    }
    pub fn updates(&self) -> u32 {
        self.updates
    }
}

/// 合并前的快照，供撤销合并时还原。
#[derive(Debug, Clone, PartialEq)]
pub struct MergeSnapshot {
    from: Cluster,
    into_before: Cluster,
    /// 合并时的 `seq`：此后记入 `into` 原始嵌入环的条目（标签 > seq）是合并后新增的，撤销时要保留。
    seq: u64,
    /// 合并前的“上一说话人”，撤销时若期间没有新归属则还原。
    last_before: Option<SpeakerId>,
}

impl MergeSnapshot {
    pub fn from_id(&self) -> SpeakerId {
        self.from.id
    }
    pub fn into_id(&self) -> SpeakerId {
        self.into_before.id
    }
}

/// 在线增量聚类器。
#[derive(Debug, Clone)]
pub struct IncrementalClusterer {
    cfg: DiarConfig,
    dim: Option<usize>,
    clusters: Vec<Cluster>,
    next_id: SpeakerId,
    seq: u64,
    scratch: Vec<f32>,
    last: Option<SpeakerId>,
}

impl IncrementalClusterer {
    pub fn new(cfg: DiarConfig) -> Result<Self, DiarError> {
        cfg.validate()?;
        let dim = cfg.dim;
        let scratch = vec![0.0; dim.unwrap_or(0)];
        Ok(Self {
            cfg,
            dim,
            clusters: Vec::new(),
            next_id: 0,
            seq: 0,
            scratch,
            last: None,
        })
    }

    pub fn config(&self) -> &DiarConfig {
        &self.cfg
    }
    pub fn dim(&self) -> Option<usize> {
        self.dim
    }
    pub fn clusters(&self) -> &[Cluster] {
        &self.clusters
    }
    pub fn len(&self) -> usize {
        self.clusters.len()
    }
    pub fn is_empty(&self) -> bool {
        self.clusters.is_empty()
    }
    pub fn cluster(&self, id: SpeakerId) -> Option<&Cluster> {
        self.clusters.iter().find(|c| c.id == id)
    }
    /// 最近一次归属的簇（供“太短沿用上一说话人”）。
    pub fn last_speaker(&self) -> Option<SpeakerId> {
        self.last
    }

    /// 校验并把嵌入归一化写入 `scratch`；校验（非空/有限/非零/维度）全部先于任何写入，出错不改状态。
    fn prepare(&mut self, embedding: &[f32]) -> Result<(), DiarError> {
        vecops::validate(embedding)?;
        if let Some(d) = self.dim {
            if embedding.len() != d {
                return Err(DiarError::DimMismatch {
                    expected: d,
                    got: embedding.len(),
                });
            }
        }
        if self.scratch.len() != embedding.len() {
            // 仅第一条有效嵌入时发生一次（维度由此确定），之后热路径不再分配。
            self.scratch = vec![0.0; embedding.len()];
        }
        self.scratch.copy_from_slice(embedding);
        if !vecops::normalize_in_place(&mut self.scratch) {
            return Err(DiarError::ZeroNorm);
        }
        self.dim = Some(embedding.len());
        Ok(())
    }

    fn nearest(&self) -> Option<(usize, f32)> {
        let mut best: Option<(usize, f32)> = None;
        for (i, c) in self.clusters.iter().enumerate() {
            let d = vecops::unit_distance(&self.scratch, &c.centroid);
            if best.is_none_or(|(_, bd)| d < bd) {
                best = Some((i, d));
            }
        }
        best
    }

    /// 归属一条嵌入（`secs` 为该语音段时长，秒）。非法输入返回 `Err` 且不改变任何状态。
    pub fn assign(&mut self, embedding: &[f32], secs: f32) -> Result<Assignment, DiarError> {
        if !secs.is_finite() || secs < 0.0 {
            return Err(DiarError::InvalidDuration);
        }
        // prepare 的全部校验都在改动状态之前完成，失败时聚类器保持原样。
        self.prepare(embedding)?;
        let assign_d = self.cfg.assign_distance;
        let nearest = self.nearest();

        if let Some((idx, dist)) = nearest {
            if dist < assign_d {
                let update = dist < self.cfg.update_distance && secs >= self.cfg.min_update_secs;
                let keep = self.cfg.centroid_keep;
                self.seq += 1;
                let seq = self.seq;
                let scratch = &self.scratch;
                let Some(c) = self.clusters.get_mut(idx) else {
                    return Err(DiarError::UnknownSpeaker);
                };
                c.secs += secs;
                if update {
                    for (m, e) in c.centroid.iter_mut().zip(scratch) {
                        *m = keep * *m + (1.0 - keep) * *e;
                    }
                    // 均值退化为零（旧质心与新嵌入恰好相反且 keep=0.5）时保持旧方向不动。
                    if !vecops::normalize_in_place(&mut c.centroid) {
                        c.centroid.copy_from_slice(scratch);
                    }
                    c.raw.push(scratch, seq);
                    c.updates += 1;
                }
                let id = c.id;
                self.last = Some(id);
                return Ok(Assignment {
                    speaker: Speaker::Peer(id),
                    confidence: (1.0 - dist / assign_d).clamp(0.0, 1.0),
                    distance: dist,
                    kind: if update {
                        AssignKind::Updated
                    } else {
                        AssignKind::Matched
                    },
                    uncertain: dist >= self.cfg.update_distance,
                });
            }
        }

        if secs >= self.cfg.min_new_speaker_secs {
            if self.clusters.len() >= self.cfg.max_speakers {
                // 人数上限：不新建，归入最近簇并标不确定（spec：低置信时不新建簇）。
                if let Some((idx, dist)) = nearest {
                    self.seq += 1;
                    if let Some(c) = self.clusters.get_mut(idx) {
                        c.secs += secs;
                        let id = c.id;
                        self.last = Some(id);
                        return Ok(Assignment {
                            speaker: Speaker::Peer(id),
                            confidence: 0.0,
                            distance: dist,
                            kind: AssignKind::CapForced,
                            uncertain: true,
                        });
                    }
                }
            }
            self.seq += 1;
            let id = self.next_id;
            self.next_id += 1;
            let cluster = Cluster::new(id, &self.scratch, self.cfg.raw_keep, secs, self.seq);
            self.clusters.push(cluster);
            self.last = Some(id);
            let (distance, confidence) = match nearest {
                Some((_, d)) => (d, (d / assign_d).min(2.0) / 2.0),
                None => (f32::INFINITY, 1.0),
            };
            return Ok(Assignment {
                speaker: Speaker::Peer(id),
                confidence,
                distance,
                kind: AssignKind::Created,
                uncertain: false,
            });
        }

        // 太短且不像任何已知说话人：沿用上一个。
        let speaker = self.last.map_or(Speaker::Unknown, Speaker::Peer);
        Ok(Assignment {
            speaker,
            confidence: 0.0,
            distance: nearest.map_or(f32::INFINITY, |(_, d)| d),
            kind: AssignKind::Carried,
            uncertain: true,
        })
    }

    /// 把 `from` 并入 `into`：两簇的原始嵌入合并（保留最近 `raw_keep` 条），**用原始嵌入重算质心**。
    /// 返回快照供撤销。`from` 之后不再被分配（id 不复用）。
    pub fn merge(&mut self, from: SpeakerId, into: SpeakerId) -> Result<MergeSnapshot, DiarError> {
        if from == into {
            return Err(DiarError::UnknownSpeaker);
        }
        let fi = self
            .clusters
            .iter()
            .position(|c| c.id == from)
            .ok_or(DiarError::UnknownSpeaker)?;
        let ti = self
            .clusters
            .iter()
            .position(|c| c.id == into)
            .ok_or(DiarError::UnknownSpeaker)?;
        let (Some(from_c), Some(into_c)) = (self.clusters.get(fi), self.clusters.get(ti)) else {
            return Err(DiarError::UnknownSpeaker);
        };
        let snapshot = MergeSnapshot {
            from: from_c.clone(),
            into_before: into_c.clone(),
            seq: self.seq,
            last_before: self.last,
        };
        let src = self.clusters.remove(fi);
        let ti = self
            .clusters
            .iter()
            .position(|c| c.id == into)
            .ok_or(DiarError::UnknownSpeaker)?;
        let keep = self.cfg.raw_keep;
        if let Some(dst) = self.clusters.get_mut(ti) {
            let mut all: Vec<(u64, Vec<f32>)> = dst
                .raw
                .iter()
                .chain(src.raw.iter())
                .map(|(v, t)| (t, v.to_vec()))
                .collect();
            all.sort_by_key(|(t, _)| *t);
            let skip = all.len().saturating_sub(keep);
            let mut ring = EmbedRing::new(dst.centroid.len(), keep);
            for (t, v) in all.into_iter().skip(skip) {
                ring.push(&v, t);
            }
            dst.raw = ring;
            dst.secs += src.secs;
            dst.updates += src.updates;
            let mut centroid = dst.centroid.clone();
            if dst.raw.mean_unit_into(&mut centroid) {
                dst.centroid = centroid;
            }
        }
        if self.last == Some(from) {
            self.last = Some(into);
        }
        Ok(snapshot)
    }

    /// 还原一次合并（撤销）。`into` 必须仍存在。
    pub fn restore(&mut self, snapshot: MergeSnapshot) -> Result<(), DiarError> {
        let MergeSnapshot {
            from,
            mut into_before,
            seq,
            last_before,
        } = snapshot;
        if self.clusters.iter().any(|c| c.id == from.id) {
            return Err(DiarError::UnknownSpeaker);
        }
        let ti = self
            .clusters
            .iter()
            .position(|c| c.id == into_before.id)
            .ok_or(DiarError::UnknownSpeaker)?;
        let keep = self.cfg.centroid_keep;
        let into_id = into_before.id;
        if let Some(slot) = self.clusters.get_mut(ti) {
            // 合并期间新归入该簇的语音（时长、质心更新）不能丢：记到 `into`（撤销后沿用的 id）上。
            // 质心更新只在记入原始环时发生，所以按序重放这些嵌入的 EMA 即可还原质心。
            let added: Vec<(Vec<f32>, u64)> = slot
                .raw
                .iter()
                .filter(|(_, t)| *t > seq)
                .map(|(v, t)| (v.to_vec(), t))
                .collect();
            for (v, t) in &added {
                for (m, e) in into_before.centroid.iter_mut().zip(v) {
                    *m = keep * *m + (1.0 - keep) * *e;
                }
                vecops::normalize_in_place(&mut into_before.centroid);
                into_before.raw.push(v, *t);
            }
            into_before.secs += (slot.secs - into_before.secs - from.secs).max(0.0);
            into_before.updates += slot
                .updates
                .saturating_sub(into_before.updates.saturating_add(from.updates));
            *slot = into_before;
        }
        // 合并时 `last` 从 `from` 改指 `into`；期间没有新归属（seq 未变）才还原。
        if self.seq == seq && last_before == Some(from.id) && self.last == Some(into_id) {
            self.last = last_before;
        }
        self.clusters.push(from);
        Ok(())
    }

    /// 质心足够近、应当合并的簇对 `(from, into, 距离)`；`into` 取 id 较小者。只列出不执行。
    pub fn mergeable_pairs(&self) -> Vec<(SpeakerId, SpeakerId, f32)> {
        let mut out = Vec::new();
        for (i, a) in self.clusters.iter().enumerate() {
            for b in self.clusters.iter().skip(i + 1) {
                let d = vecops::unit_distance(&a.centroid, &b.centroid);
                if d < self.cfg.merge_distance {
                    let (into, from) = if a.id < b.id {
                        (a.id, b.id)
                    } else {
                        (b.id, a.id)
                    };
                    out.push((from, into, d));
                }
            }
        }
        out
    }

    /// 离线回填发现了在线没有的说话人：用这批（已校验的）嵌入新建一个簇。
    /// 已达人数上限返回 `Ok(None)`。
    pub fn adopt(
        &mut self,
        embeddings: &[&[f32]],
        secs: f32,
    ) -> Result<Option<SpeakerId>, DiarError> {
        if self.clusters.len() >= self.cfg.max_speakers {
            return Ok(None);
        }
        let Some(first) = embeddings.first() else {
            return Err(DiarError::EmptyInput);
        };
        let dim = self.dim.unwrap_or(first.len());
        let mut ring = EmbedRing::new(dim, self.cfg.raw_keep);
        let mut buf = vec![0.0f32; dim];
        for e in embeddings {
            vecops::validate(e)?;
            if e.len() != dim {
                return Err(DiarError::DimMismatch {
                    expected: dim,
                    got: e.len(),
                });
            }
            buf.copy_from_slice(e);
            vecops::normalize_in_place(&mut buf);
            self.seq += 1;
            ring.push(&buf, self.seq);
        }
        let mut centroid = vec![0.0f32; dim];
        if !ring.mean_unit_into(&mut centroid) {
            return Err(DiarError::ZeroNorm);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.dim = Some(dim);
        if self.scratch.len() != dim {
            self.scratch = vec![0.0; dim];
        }
        self.clusters.push(Cluster {
            id,
            centroid,
            raw: ring,
            secs,
            updates: 1,
        });
        Ok(Some(id))
    }
}
