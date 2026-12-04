//! 命名回填：把已知声纹（用户命名过的说话人）与当前簇做**双向唯一匹配**（借鉴 hyprnote）。
//!
//! 一个簇 C 与声纹 P 配对须同时满足：
//! 1. C 的最佳声纹是 P，相似度 ≥ `score`，且领先次佳 ≥ `gap`（且严格大于 0，平局不配）；
//! 2. P 的最佳簇也是 C，同样满足 score/gap。
//!
//! 任一方向冲突或平局都不配对（宁可不命名，也不错命名）。`score`/`gap` 为**相似度**（不是距离），
//! 初值 0.62/0.08，**待 T-0027 在 CAM++ 上标定**。

use crate::clusterer::SpeakerId;
use crate::vecops;

/// 跨会声纹命名阈值（卡 13，Cicada `SpeakerProfiles.swift:50-55` `SpeakerMatchPolicy`）。
/// 与本文件上面的**会内**回填阈值（0.62/0.08）是两回事：跨会错名的代价更高，门槛更严。
pub const CROSS_MEETING_AUTO: f32 = 0.70;
/// 只给“建议”，等用户确认；与自动线之间留出灰区。
pub const CROSS_MEETING_SUGGESTED: f32 = 0.55;
/// 最佳声纹必须领先次佳这么多，才允许静默命名（避免两人生音相近时来回跳）。
pub const CROSS_MEETING_MARGIN: f32 = 0.08;

/// 显示名的来源。命名优先级：用户命名 > 声纹库 > 模型猜测（Cicada `SpeakerLabels.names`）。
/// 界面必须能区分“猜测”，不能把猜测显示得像已确认。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameSource {
    User,
    Profile,
    Guess,
}

/// 按优先级取一个显示名：用户命名（非空）→ 声纹库（非空）→ 模型猜测（非空）。
pub fn resolve_name(
    user: Option<&str>,
    profile: Option<&str>,
    guess: Option<&str>,
) -> Option<(String, NameSource)> {
    let pick = |v: Option<&str>, source: NameSource| {
        v.map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| (s.to_string(), source))
    };
    pick(user, NameSource::User)
        .or_else(|| pick(profile, NameSource::Profile))
        .or_else(|| pick(guess, NameSource::Guess))
}

/// 已知声纹（来自 store 的 speakers/音色，经 trait/参数传入，本 crate 不依赖 store）。
#[derive(Debug, Clone, PartialEq)]
pub struct NamedProfile {
    pub id: u64,
    pub name: String,
    pub embedding: Vec<f32>,
}

/// 一对匹配结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NameMatch {
    pub cluster: SpeakerId,
    pub profile: u64,
    pub score: f32,
}

fn similarity(a: &[f32], b: &[f32]) -> Option<f32> {
    vecops::cosine_distance(a, b).map(|d| 1.0 - d)
}

/// 某一行/列的“最佳项与次佳项”：返回 (最佳下标, 最佳分, 次佳分)。无有效项返回 `None`。
fn top_two(scores: impl Iterator<Item = Option<f32>>) -> Option<(usize, f32, f32)> {
    let mut best: Option<(usize, f32)> = None;
    let mut second = f32::NEG_INFINITY;
    for (i, s) in scores.enumerate() {
        let Some(s) = s else { continue };
        match best {
            None => best = Some((i, s)),
            Some((_, bs)) if s > bs => {
                second = bs;
                best = Some((i, s));
            }
            Some(_) => {
                if s > second {
                    second = s;
                }
            }
        }
    }
    best.map(|(i, s)| (i, s, second))
}

fn passes(best: f32, second: f32, score: f32, gap: f32) -> bool {
    if best < score {
        return false;
    }
    if second == f32::NEG_INFINITY {
        return true; // 只有一个有效候选
    }
    let d = best - second;
    d >= gap && d > 0.0
}

/// 双向唯一匹配。`clusters` 为 `(簇 id, 质心)`。输出按簇 id 升序。
pub fn match_names(
    clusters: &[(SpeakerId, &[f32])],
    profiles: &[NamedProfile],
    score: f32,
    gap: f32,
) -> Vec<NameMatch> {
    if !(score.is_finite() && gap.is_finite()) {
        return Vec::new();
    }
    let sim = |ci: usize, pi: usize| -> Option<f32> {
        let c = clusters.get(ci)?;
        let p = profiles.get(pi)?;
        similarity(c.1, &p.embedding)
    };
    let mut out = Vec::new();
    for (ci, (cid, _)) in clusters.iter().enumerate() {
        let Some((pi, s1, s2)) = top_two((0..profiles.len()).map(|pi| sim(ci, pi))) else {
            continue;
        };
        if !passes(s1, s2, score, gap) {
            continue;
        }
        // 反向：该声纹的最佳簇必须还是这个簇。
        let Some((back, b1, b2)) = top_two((0..clusters.len()).map(|c2| sim(c2, pi))) else {
            continue;
        };
        if back != ci || !passes(b1, b2, score, gap) {
            continue;
        }
        if let Some(p) = profiles.get(pi) {
            out.push(NameMatch {
                cluster: *cid,
                profile: p.id,
                score: s1,
            });
        }
    }
    out.sort_by_key(|m| m.cluster);
    out
}

#[cfg(test)]
mod name_tests {
    use super::*;

    #[test]
    fn cross_meeting_thresholds_match_cicada() {
        assert_eq!(CROSS_MEETING_AUTO, 0.70);
        assert_eq!(CROSS_MEETING_SUGGESTED, 0.55);
        assert_eq!(CROSS_MEETING_MARGIN, 0.08);
    }

    #[test]
    fn naming_priority_is_user_then_profile_then_guess() {
        assert_eq!(
            resolve_name(Some("小王"), Some("库里名字"), Some("猜测")),
            Some(("小王".into(), NameSource::User))
        );
        assert_eq!(
            resolve_name(Some("  "), Some("库里名字"), Some("猜测")),
            Some(("库里名字".into(), NameSource::Profile))
        );
        assert_eq!(
            resolve_name(None, None, Some("猜测")),
            Some(("猜测".into(), NameSource::Guess))
        );
        assert_eq!(resolve_name(None, Some(""), None), None);
    }
}
