//! 说话人区分的全部可调参数。
//!
//! 阈值默认值已由 T-0027 用 CAM++ 在 AliMeeting Eval / AISHELL-4 test 抽样上**标定**（扫 0.3–0.9，步长 0.05；结果表见
//! git 历史「T-0027」，复现 `cargo run --release -p ptt-diar --example calibrate -- <嵌入目录> online`）：归属 0.50、更新 0.40、新说话人最短 3.0s、
//! 自动合并 0.30、离线切割 0.55（原 FluidAudio/WeSpeaker 初值 0.65/0.45/1.0s/0.40/0.65 在 CAM++ 上过松，会把不同人并成一簇）。
//! 仍属“抽样、远场第 0 通道、oracle 分段”的量级结论，**真人实录/真机复核见 README.md「已知限制」**。
//! 阈值一律放在这里，逻辑代码里不得写死。距离均为余弦距离 `1 - cos`（0 同向，1 正交，2 反向）。

use crate::error::DiarError;

/// 嵌入模型要求的采样率（Hz）。
pub const SAMPLE_RATE: u32 = 16_000;

/// 说话人区分档位，对应配置键 `perf.diarization`（`spec/config.schema.json`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiarLevel {
    /// 完整在线聚类，上限 8 人，全局重聚类回填。
    High,
    /// 完整在线聚类，上限 6 人，回填频率低。
    Mid,
    /// 不聚类，只区分“我 / 对方”（对方固定 spk0）。
    Low,
    /// 关闭：不带说话人标签。
    Off,
}

impl DiarLevel {
    /// 解析 `perf.diarization` 的取值；未知值返回 `None`（调用方按 off 处理并提示）。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "high" => Some(Self::High),
            "mid" => Some(Self::Mid),
            "low" => Some(Self::Low),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// 聚类与回填参数。
#[derive(Debug, Clone, PartialEq)]
pub struct DiarConfig {
    pub level: DiarLevel,
    /// 嵌入维度；`None` = 由第一条有效嵌入确定（CAM++ 3D-Speaker 为 192，真机核实）。
    pub dim: Option<usize>,
    /// 归属距离：与最近质心距离 `<` 此值则归入该簇。T-0027 标定 0.50（0.40–0.50 为平台，≥0.55 起 DER 陡升；原初值 0.65）。
    pub assign_distance: f32,
    /// 质心更新距离：归入且距离 `<` 此值（并满足 `min_update_secs`）才更新质心。T-0027 标定 0.40（= 归属距离 −0.10；−0.30 起变差；原 0.45）。
    pub update_distance: f32,
    /// 质心更新所需最短语音时长（秒）。2.0（T-0027 扫 1.0/2.0 无差别，保持）。
    pub min_update_secs: f32,
    /// 新开说话人所需最短语音时长（秒）。T-0027 标定 3.0：1.0s 会把噪声/短促段切成碎簇（AISHELL-4 簇数顶到上限 8），3.0s 起簇数与真值一致；代价是新人的 <3s 短句暂记为上一人并标 `?`。
    pub min_new_speaker_secs: f32,
    /// 低于此时长（秒）不提取嵌入，沿用上一说话人并标 `?`。T-0027 核实 0.8s（截取前 0.5s 识别正确率 91%，0.8s 96%，1.0s 98%，sherpa `is_ready` 5ms 即为真，不能当长度门槛）。
    pub min_embed_secs: f32,
    /// 质心 EMA 中保留旧值的比例（0.8/0.9/0.95 差别 <1 个百分点 DER，保持 0.9）。
    pub centroid_keep: f32,
    /// 说话人（簇）数上限（high 8 / mid 6 / low 2，spec §3）。
    pub max_speakers: usize,
    /// 每簇保留的最近原始嵌入条数（FluidAudio/卡：50）。
    pub raw_keep: usize,
    /// 在线自动合并：两簇质心距离 `<` 此值视为同一人。T-0027 标定 0.30（0.40 起轻微有害，0.50 使 DER 升到 8–14%；须明显小于归属距离）。
    pub merge_distance: f32,
    /// 命名回填：余弦相似度下限（注意是相似度不是距离）。T-0027 核实 0.62 落在平台区：同会议前后半场同人 ≥0.77 全通过，异人误配率 0.60–0.75 区间恒为 0.9%（尾部为个别跨会议高相似对，可能是同一人），故保持 0.62。
    pub name_score: f32,
    /// 命名回填：最佳与次佳的相似度差下限（0.08，样本内无误配，无数据支持调整，保持）。
    pub name_gap: f32,
    /// 离线层次聚类的切割距离。T-0027 标定 0.55（不设簇数上限时 DER 1.7%、主要簇数全对；注意带上限 8 时平均链接会把真人合并而保留离群点，待后续评估）。
    pub offline_cut_distance: f32,
    /// 嵌入提取连续失败多少次后降级为“我/对方”（自拟 3）。
    pub max_consecutive_failures: u32,
    /// 全部原始嵌入日志（供会后离线回填）的容量上限，防内存增长。
    pub offline_log_cap: usize,
}

impl Default for DiarConfig {
    fn default() -> Self {
        Self::for_level(DiarLevel::High)
    }
}

impl DiarConfig {
    /// 按档位取默认参数（人数上限随档位）。
    pub fn for_level(level: DiarLevel) -> Self {
        let max_speakers = match level {
            DiarLevel::High => 8,
            DiarLevel::Mid => 6,
            DiarLevel::Low => 2,
            DiarLevel::Off => 1,
        };
        Self {
            level,
            dim: None,
            assign_distance: 0.50,
            update_distance: 0.40,
            min_update_secs: 2.0,
            min_new_speaker_secs: 3.0,
            min_embed_secs: 0.8,
            centroid_keep: 0.9,
            max_speakers,
            raw_keep: 50,
            merge_distance: 0.30,
            name_score: 0.62,
            name_gap: 0.08,
            offline_cut_distance: 0.55,
            max_consecutive_failures: 3,
            offline_log_cap: 1024,
        }
    }

    /// 校验取值；任一为 NaN/越界返回 `InvalidConfig(字段名)`。
    pub fn validate(&self) -> Result<(), DiarError> {
        fn in_range(v: f32, lo: f32, hi: f32) -> bool {
            v.is_finite() && v >= lo && v <= hi
        }
        let checks: [(&'static str, bool); 12] = [
            ("assign_distance", in_range(self.assign_distance, 0.0, 2.0)),
            ("update_distance", in_range(self.update_distance, 0.0, 2.0)),
            (
                "min_update_secs",
                in_range(self.min_update_secs, 0.0, 3600.0),
            ),
            (
                "min_new_speaker_secs",
                in_range(self.min_new_speaker_secs, 0.0, 3600.0),
            ),
            ("min_embed_secs", in_range(self.min_embed_secs, 0.0, 3600.0)),
            ("centroid_keep", in_range(self.centroid_keep, 0.0, 1.0)),
            ("merge_distance", in_range(self.merge_distance, 0.0, 2.0)),
            ("name_score", in_range(self.name_score, -1.0, 1.0)),
            ("name_gap", in_range(self.name_gap, 0.0, 2.0)),
            (
                "offline_cut_distance",
                in_range(self.offline_cut_distance, 0.0, 2.0),
            ),
            ("max_speakers", self.max_speakers >= 1),
            ("raw_keep", self.raw_keep >= 1 && self.offline_log_cap >= 1),
        ];
        for (name, ok) in checks {
            if !ok {
                return Err(DiarError::InvalidConfig(name));
            }
        }
        if self.dim == Some(0) {
            return Err(DiarError::InvalidConfig("dim"));
        }
        Ok(())
    }
}

/// 会后/周期回填是否到点（spec §3：high 每 15 条语音段或 60s；mid 仅句末 + 每 120s；low/off 不回填）。
/// 间隔常量为 spec 初值（**待标定**）。
pub fn backfill_due(
    level: DiarLevel,
    segments_since: u32,
    secs_since: f32,
    at_sentence_end: bool,
) -> bool {
    match level {
        DiarLevel::High => segments_since >= 15 || secs_since >= 60.0,
        DiarLevel::Mid => (at_sentence_end && segments_since > 0) || secs_since >= 120.0,
        DiarLevel::Low | DiarLevel::Off => false,
    }
}
