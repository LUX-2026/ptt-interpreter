//! 说话人区分门面：把“嵌入提取 + 在线聚类 + 账本 + 离线回填 + 降级”串起来，供 app 层装配。
//!
//! 降级（C 档或嵌入失败）：`Low` 档只区分“我/对方”（对方固定 `spk0`）；`Off` 不带标签；
//! `High/Mid` 在没有提取器、或提取连续失败 `max_consecutive_failures` 次后自动降为“我/对方”。
//! 任何情况下本模块**不返回错误给字幕/翻译链路**：失败只意味着归属变为沿用上一说话人/“对方”。

use crate::book::{Action, BookError, LogEntry, SpeakerBook, SpeakerKey, UttId};
use crate::clusterer::{
    AssignKind, Assignment, IncrementalClusterer, MergeSnapshot, Speaker, SpeakerId,
};
use crate::config::{DiarConfig, DiarLevel, SAMPLE_RATE};
use crate::error::{DiarError, ExtractError};
use crate::extractor::EmbeddingExtractor;
use crate::naming::{match_names, NameMatch, NamedProfile};
use crate::offline::average_linkage;
use crate::vecops::{self, EmbedRing};

use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiarMode {
    /// 完整聚类。
    Full,
    /// 仅区分“我/对方”。
    MeVsPeer,
    /// 关闭，不带说话人标签。
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DegradeReason {
    /// 配置档位为 low。
    LevelLow,
    /// 配置档位为 off。
    LevelOff,
    /// 没有可用的嵌入模型/提取器。
    ExtractorUnavailable,
    /// 嵌入提取连续失败。
    ExtractFailures,
}

/// 一次“对方”语音段的处理结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiarOutput {
    pub assignment: Assignment,
    /// 账本里的说话人行 key（Off 时为 `None`）。
    pub key: Option<SpeakerKey>,
    /// 本次调用导致降级时给出原因（只在发生的那一次返回，供 app 层提示一次）。
    pub degraded: Option<DegradeReason>,
}

pub struct Diarizer {
    cfg: DiarConfig,
    mode: DiarMode,
    reason: Option<DegradeReason>,
    extractor: Option<Box<dyn EmbeddingExtractor>>,
    clusterer: IncrementalClusterer,
    book: SpeakerBook,
    buf: Vec<f32>,
    failures: u32,
    log: Option<EmbedRing>,
    merge_snaps: Vec<(u64, MergeSnapshot)>,
    /// 用户撤销过的合并对（有序簇 id 对）：`auto_merge` 不再自动合回。
    rejected_merges: BTreeSet<(SpeakerId, SpeakerId)>,
}

fn pair_key(a: SpeakerId, b: SpeakerId) -> (SpeakerId, SpeakerId) {
    (a.min(b), a.max(b))
}

impl Diarizer {
    pub fn new(
        mut cfg: DiarConfig,
        extractor: Option<Box<dyn EmbeddingExtractor>>,
    ) -> Result<Self, DiarError> {
        cfg.validate()?;
        let (mode, reason) = match cfg.level {
            DiarLevel::Off => (DiarMode::Off, Some(DegradeReason::LevelOff)),
            DiarLevel::Low => (DiarMode::MeVsPeer, Some(DegradeReason::LevelLow)),
            DiarLevel::High | DiarLevel::Mid => match &extractor {
                Some(_) => (DiarMode::Full, None),
                None => (
                    DiarMode::MeVsPeer,
                    Some(DegradeReason::ExtractorUnavailable),
                ),
            },
        };
        let mut buf = Vec::new();
        if let Some(ex) = &extractor {
            let d = ex.dim();
            if d == 0 {
                return Err(DiarError::InvalidConfig("dim"));
            }
            if let Some(want) = cfg.dim {
                if want != d {
                    return Err(DiarError::DimMismatch {
                        expected: want,
                        got: d,
                    });
                }
            }
            cfg.dim = Some(d);
            buf = vec![0.0; d];
        }
        let clusterer = IncrementalClusterer::new(cfg.clone())?;
        Ok(Self {
            cfg,
            mode,
            reason,
            extractor,
            clusterer,
            book: SpeakerBook::new(),
            buf,
            failures: 0,
            log: None,
            merge_snaps: Vec::new(),
            rejected_merges: BTreeSet::new(),
        })
    }

    pub fn mode(&self) -> DiarMode {
        self.mode
    }
    pub fn degrade_reason(&self) -> Option<DegradeReason> {
        self.reason
    }
    /// 字幕/翻译提示词是否应带说话人标签（Off 时省略，spec §1）。
    pub fn labels_enabled(&self) -> bool {
        self.mode != DiarMode::Off
    }
    pub fn book(&self) -> &SpeakerBook {
        &self.book
    }
    pub fn clusterer(&self) -> &IncrementalClusterer {
        &self.clusterer
    }

    /// 运行时降级（如能力档位变为 C、内存告急）。已上屏的标签不变。
    pub fn degrade(&mut self, reason: DegradeReason) {
        if self.mode == DiarMode::Full {
            self.mode = DiarMode::MeVsPeer;
            self.reason = Some(reason);
        }
    }

    /// 恢复降级：嵌入提取已修复（模型重装、用户点“重试”、内存恢复）后调用，回到完整聚类并清零失败计数。
    /// 仅当配置档位是 high/mid 且装有提取器、当前处于运行期降级时才恢复；返回是否真的恢复了。
    /// 配置档位本身是 low/off、或没有提取器时返回 `false`（那不是“降级”）。
    pub fn reset_degrade(&mut self) -> bool {
        let level_ok = matches!(self.cfg.level, DiarLevel::High | DiarLevel::Mid);
        if self.mode == DiarMode::MeVsPeer && level_ok && self.extractor.is_some() {
            self.mode = DiarMode::Full;
            self.reason = None;
            self.failures = 0;
            true
        } else {
            false
        }
    }

    fn key_of(&mut self, s: Speaker) -> SpeakerKey {
        match s {
            Speaker::Me => SpeakerBook::ME,
            Speaker::Peer(c) => self.book.ensure_peer(c),
            Speaker::Unknown => SpeakerBook::UNKNOWN,
        }
    }

    fn finish(&mut self, utt: UttId, a: Assignment, degraded: Option<DegradeReason>) -> DiarOutput {
        let key = self.key_of(a.speaker);
        self.book.record_utt(utt, Some(key));
        DiarOutput {
            assignment: a,
            key: Some(key),
            degraded,
        }
    }

    fn carry(
        &mut self,
        utt: UttId,
        kind: AssignKind,
        degraded: Option<DegradeReason>,
    ) -> DiarOutput {
        let speaker = self
            .clusterer
            .last_speaker()
            .map_or(Speaker::Unknown, Speaker::Peer);
        self.finish(utt, Assignment::simple(speaker, kind, true), degraded)
    }

    /// “我”（麦克风链路）：固定标签，不参与聚类，不调用提取器。
    pub fn process_mine(&mut self, utt: UttId) -> DiarOutput {
        self.finish(
            utt,
            Assignment::simple(Speaker::Me, AssignKind::Mine, false),
            None,
        )
    }

    /// “对方”的一段语音（16kHz 单声道 f32）。永不返回错误；失败时沿用上一说话人并标 `?`。
    pub fn process_peer(&mut self, utt: UttId, pcm: &[f32]) -> DiarOutput {
        match self.mode {
            DiarMode::Off => DiarOutput {
                assignment: Assignment::simple(Speaker::Unknown, AssignKind::Disabled, false),
                key: None,
                degraded: None,
            },
            DiarMode::MeVsPeer => self.finish(
                utt,
                Assignment::simple(Speaker::Peer(0), AssignKind::PeerOnly, false),
                None,
            ),
            DiarMode::Full => self.process_full(utt, pcm),
        }
    }

    fn process_full(&mut self, utt: UttId, pcm: &[f32]) -> DiarOutput {
        if pcm.is_empty() {
            return self.carry(utt, AssignKind::Skipped, None);
        }
        let secs = pcm.len() as f32 / SAMPLE_RATE as f32;
        if secs < self.cfg.min_embed_secs {
            return self.carry(utt, AssignKind::Carried, None);
        }
        let Some(ex) = self.extractor.as_mut() else {
            return self.carry(utt, AssignKind::ExtractFailed, None);
        };
        let extracted = ex.extract_into(pcm, &mut self.buf);
        // “太短”只说明这一段不可用，不是提取器故障：沿用上一说话人，不计入连续失败（否则一串短句会误降级）。
        if extracted == Err(ExtractError::TooShort) {
            return self.carry(utt, AssignKind::Carried, None);
        }
        let outcome = extracted
            .map_err(DiarError::from)
            .and_then(|()| self.clusterer.assign(&self.buf, secs));
        match outcome {
            Ok(a) => {
                self.failures = 0;
                self.log_embedding(utt);
                self.finish(utt, a, None)
            }
            Err(_) => {
                self.failures += 1;
                let mut degraded = None;
                if self.failures >= self.cfg.max_consecutive_failures {
                    self.mode = DiarMode::MeVsPeer;
                    self.reason = Some(DegradeReason::ExtractFailures);
                    degraded = self.reason;
                }
                self.carry(utt, AssignKind::ExtractFailed, degraded)
            }
        }
    }

    /// 记下本段嵌入供“会后离线回填”（`recluster_offline`，当前 app 层尚未接线）用。
    /// P3-v1-06-1（已核对）：这是**固定容量的环**（`offline_log_cap`=1024 条 × `dim` 个 f32，192 维约 0.8MB），
    /// 写满后覆盖最旧的，不会无限增长；接线前白占这点内存、不影响行为。离线回填接线后消费它，
    /// 若届时要省这块内存，改成“接线后才写入”即可（FT/backlog 已登记）。
    fn log_embedding(&mut self, utt: UttId) {
        let cap = self.cfg.offline_log_cap;
        let dim = self.buf.len();
        let log = self.log.get_or_insert_with(|| EmbedRing::new(dim, cap));
        log.push(&self.buf, utt);
    }

    /// 用户操作（改名/合并/改归属/撤销/恢复）。合并会同步到聚类器（此后新语音不再进被合并的簇），
    /// 撤销合并会还原聚类器。其余操作只动账本。
    pub fn apply(&mut self, action: Action, ts: i64) -> Result<LogEntry, BookError> {
        let kind = match &action {
            Action::Undo => UndoRedo::Undo,
            Action::Redo => UndoRedo::Redo,
            _ => UndoRedo::None,
        };
        let entry = self.book.apply(action, ts)?;
        match (&entry, kind) {
            (
                LogEntry::Merge {
                    from, into, op_id, ..
                },
                UndoRedo::None | UndoRedo::Redo,
            ) => {
                // 用户（重做或手动）合并：不再是“被拒绝的自动合并”。
                self.merge_clusters(*from, *into, *op_id);
            }
            (LogEntry::Merge { op_id, .. }, UndoRedo::Undo) => {
                let snap = self
                    .merge_snaps
                    .iter()
                    .find(|(id, _)| id == op_id)
                    .map(|(_, s)| s.clone());
                if let Some(snap) = snap {
                    // 用户撤销了这次合并：记住这对簇，`auto_merge` 不再把它们合回去。
                    self.rejected_merges
                        .insert(pair_key(snap.from_id(), snap.into_id()));
                    // 还原失败（簇已不在）时保留账本侧的撤销结果，聚类器保持现状。
                    // P3-v1-06-5（已核对，有意为之）：此时账本与聚类器会不一致（账本说“已撤销合并”、聚类器仍是合并后的簇）。
                    // 不回滚账本是因为用户看到并确认过的是账本；聚类器只影响之后新语音的归属，下次自动合并/新簇会自然收敛。
                    // 失败本身不报错（用户无可操作项）；`apply` 当前没有 app 层调用方，接线时应把这里的失败记一条 warn。
                    let _ = self.clusterer.restore(snap);
                }
            }
            _ => {}
        }
        self.prune_snaps();
        Ok(entry)
    }

    fn merge_clusters(&mut self, from: SpeakerKey, into: SpeakerKey, op_id: u64) {
        let (Some(cf), Some(ci)) = (self.book.cluster_of(from), self.book.cluster_of(into)) else {
            return;
        };
        if let Ok(snap) = self.clusterer.merge(cf, ci) {
            self.rejected_merges.remove(&pair_key(cf, ci));
            self.merge_snaps.retain(|(id, _)| *id != op_id);
            self.merge_snaps.push((op_id, snap));
        }
    }

    fn prune_snaps(&mut self) {
        let live: Vec<u64> = self
            .book
            .done()
            .iter()
            .chain(self.book.undone())
            .map(LogEntry::op_id)
            .collect();
        self.merge_snaps.retain(|(id, _)| live.contains(id));
    }

    /// 自动合并质心过近的簇（每次合并都是一条可撤销的账本操作）。返回已执行的合并日志。
    pub fn auto_merge(&mut self, ts: i64) -> Vec<LogEntry> {
        let mut out = Vec::new();
        for _ in 0..self.clusterer.len() {
            // 跳过用户撤销过的合并对，否则撤销后立刻又被合回去。
            let Some((from, into, _)) = self
                .clusterer
                .mergeable_pairs()
                .into_iter()
                .find(|(f, i, _)| !self.rejected_merges.contains(&pair_key(*f, *i)))
            else {
                break;
            };
            let kf = self.book.ensure_peer(from);
            let ki = self.book.ensure_peer(into);
            match self.apply(Action::Merge { from: kf, into: ki }, ts) {
                Ok(e) => out.push(e),
                Err(_) => break,
            }
        }
        out
    }

    /// 当前账本里已命名的有效说话人（票 26）：`(label, display_name)`，供字幕窗带回后续句子/下一场。
    /// 只读内存，不读库、不做跨会持久化（N-1219：跨会声纹库不在 v2 范围）。
    pub fn known_names(&self) -> Vec<(String, String)> {
        self.book
            .active()
            .into_iter()
            .filter_map(|r| {
                r.display_name
                    .as_ref()
                    .filter(|n| !n.trim().is_empty())
                    .map(|n| (r.label.clone(), n.clone()))
            })
            .collect()
    }

    /// 把用户在历史页的改名同步到内存账本（票 26）；`label` 为稳定 `spkN`，其它标签忽略。
    /// `name=None`/空白 = 恢复默认称呼；未命名的簇会在下一次标注时按默认称呼显示。
    pub fn apply_user_rename(
        &mut self,
        label: &str,
        name: Option<&str>,
        ts: i64,
    ) -> Result<LogEntry, BookError> {
        let Some(rest) = label.strip_prefix("spk") else {
            return Err(BookError::NotFound);
        };
        let Ok(id) = rest.parse::<SpeakerId>() else {
            return Err(BookError::NotFound);
        };
        let key = self.book.ensure_peer(id);
        self.apply(
            Action::Rename {
                key,
                name: name.unwrap_or("").to_string(),
            },
            ts,
        )
    }

    /// 命名回填：把已知声纹与当前簇做双向唯一匹配，对**还没有显示名**的簇改名（不覆盖用户已改的名）。
    /// 每项返回匹配与改名结果（已有显示名 → `Err(Unchanged)`）。
    pub fn backfill_names(
        &mut self,
        profiles: &[NamedProfile],
        ts: i64,
    ) -> Vec<(NameMatch, Result<LogEntry, BookError>)> {
        let clusters: Vec<(SpeakerId, &[f32])> = self
            .clusterer
            .clusters()
            .iter()
            .map(|c| (c.id(), c.centroid()))
            .collect();
        let matches = match_names(&clusters, profiles, self.cfg.name_score, self.cfg.name_gap);
        let mut out = Vec::new();
        for m in matches {
            let key = self.book.ensure_peer(m.cluster);
            let Some(p) = profiles.iter().find(|p| p.id == m.profile) else {
                continue;
            };
            let already = self.book.row(key).is_some_and(|r| r.display_name.is_some());
            let res = if already {
                Err(BookError::Unchanged)
            } else {
                self.apply(
                    Action::Rename {
                        key,
                        name: p.name.clone(),
                    },
                    ts,
                )
            };
            out.push((m, res));
        }
        out
    }

    /// 会后/周期离线回填：对已记录的全部嵌入做平均链接层次聚类，按重叠最多对齐到在线簇 id，
    /// 整批改归属（跳过用户手动改过的句子与“我”）。返回回填日志；无改动返回 `None`。
    /// 在线没有的新说话人会通过 `adopt` 加入聚类器（受人数上限限制）。
    pub fn recluster_offline(&mut self, ts: i64) -> Result<Option<LogEntry>, DiarError> {
        if self.mode != DiarMode::Full {
            return Ok(None);
        }
        let Some(log) = self.log.as_ref() else {
            return Ok(None);
        };
        let dim = self.buf.len();
        let mut points = Vec::with_capacity(log.len() * dim);
        let mut utts: Vec<UttId> = Vec::with_capacity(log.len());
        let mut row = vec![0.0f32; dim];
        for (v, utt) in log.iter() {
            row.copy_from_slice(v);
            if !vecops::normalize_in_place(&mut row) {
                continue;
            }
            points.extend_from_slice(&row);
            utts.push(utt);
        }
        let labels = average_linkage(
            &points,
            dim,
            self.cfg.offline_cut_distance,
            self.cfg.max_speakers,
        )?;

        // 在线归属（簇 id）与离线标签的重叠计数。
        let mut overlap: BTreeMap<(usize, SpeakerId), usize> = BTreeMap::new();
        for (utt, label) in utts.iter().zip(&labels) {
            let raw = self.book.raw_speaker(*utt).flatten();
            if let Some(c) = self.book.resolve(raw).and_then(|k| self.book.cluster_of(k)) {
                *overlap.entry((*label, c)).or_insert(0) += 1;
            }
        }
        let mut pairs: Vec<((usize, SpeakerId), usize)> = overlap.into_iter().collect();
        pairs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut label_to_cluster: BTreeMap<usize, SpeakerId> = BTreeMap::new();
        for ((label, cluster), _) in pairs {
            if !label_to_cluster.contains_key(&label)
                && !label_to_cluster.values().any(|c| *c == cluster)
            {
                label_to_cluster.insert(label, cluster);
            }
        }
        // 没有对应在线簇的离线标签：新建簇。
        let max_label = labels.iter().copied().max().map_or(0, |m| m + 1);
        for label in 0..max_label {
            if label_to_cluster.contains_key(&label) {
                continue;
            }
            let members: Vec<&[f32]> = labels
                .iter()
                .enumerate()
                .filter(|(_, l)| **l == label)
                .filter_map(|(i, _)| points.get(i * dim..(i + 1) * dim))
                .collect();
            if members.is_empty() {
                continue;
            }
            if let Some(id) = self.clusterer.adopt(&members, 0.0)? {
                label_to_cluster.insert(label, id);
            }
        }
        let mut moves: Vec<(UttId, SpeakerKey)> = Vec::new();
        for (utt, label) in utts.iter().zip(&labels) {
            if let Some(c) = label_to_cluster.get(label) {
                moves.push((*utt, self.book.ensure_peer(*c)));
            }
        }
        Ok(self.book.apply_recluster(&moves, ts))
    }
}

enum UndoRedo {
    None,
    Undo,
    Redo,
}
