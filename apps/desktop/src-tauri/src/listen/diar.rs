//! 说话人标注适配：把 `ptt_diar::Diarizer`（对方的一段 16kHz 语音 → 说话人）包成 [`SpeakerTagger`]。
//!
//! 降级策略在 `Diarizer` 内（档位 low/off、无提取器、连续失败 → 仅“对方”或不标注），**降级绝不向字幕/翻译链路抛错**。
//! 标签恒为账本的稳定 `label`（`spkN`），**不返回显示名**（X-20）：显示名/“对方 A”由前端解析，
//! 否则日后接线 `apply`（改名）后，显示名会被当成 label 写进 `speakers` 表。`off` 档不标注（返回 `None`）。
//! 不确定标志（灰区/太短沿用/满员强制/提取失败）随 [`SpeakerTag::uncertain`] 带出（V2-04）。
//! 运行期降级（装了模型却推理失败 / 高档位找不到嵌入模型）只在**第一次**经 [`SpeakerTag::degraded`] 带出（V2-07），
//! 由 actor 转成一次用户可见的提示；档位本就是 low/off 不算“降级”。
//! 注意：说话人账本在内存里，会后回填/改名命令（`speakers_*`）走 SQLite（`history_svc`），与这里的内存账本互不相通。

use std::sync::Mutex;

use ptt_diar::{DegradeReason, Diarizer};

use super::ports::{KnownSpeaker, SpeakerTag, SpeakerTagger};

pub struct DiarTagger {
    inner: Mutex<Diarizer>,
    /// 构造时的档位是否真的开着标注（`enabled()` 的返回，无锁读）。
    /// 运行期 `Diarizer::mode` 只在 Full↔MeVsPeer 之间变（降级/恢复），不会回到 Off，所以缓存安全。
    enabled: bool,
    /// 已经提示过的降级原因（同一原因只提示一次）。
    notified: Mutex<Option<DegradeReason>>,
}

impl DiarTagger {
    pub fn new(d: Diarizer) -> Self {
        Self {
            enabled: d.labels_enabled(),
            inner: Mutex::new(d),
            notified: Mutex::new(None),
        }
    }

    /// 需要告知用户的运行期降级原因 → 固定标签（`perf_warning{kind:"diar_degraded"}` 的 `value` 不带，hint 由出口给白话）。
    fn user_visible(reason: DegradeReason) -> Option<&'static str> {
        match reason {
            DegradeReason::ExtractorUnavailable => Some("extractor_unavailable"),
            DegradeReason::ExtractFailures => Some("extract_failures"),
            // 档位本就是 low/off：用户自己选的，不是“降级”。
            DegradeReason::LevelLow | DegradeReason::LevelOff => None,
        }
    }
}

impl SpeakerTagger for DiarTagger {
    fn tag(&self, utt_id: u64, pcm_16k: &[f32]) -> Option<String> {
        self.tag_ex(utt_id, pcm_16k).map(|t| t.label)
    }

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn tag_ex(&self, utt_id: u64, pcm_16k: &[f32]) -> Option<SpeakerTag> {
        let mut d = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !d.labels_enabled() {
            return None;
        }
        let out = d.process_peer(utt_id, pcm_16k);
        let label = d.book().row(out.key?)?.label.clone();
        let reason = out.degraded.or_else(|| d.degrade_reason());
        drop(d);
        let degraded = reason.and_then(|r| {
            let label = Self::user_visible(r)?;
            let mut n = self
                .notified
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *n == Some(r) {
                None
            } else {
                *n = Some(r);
                Some(label)
            }
        });
        Some(SpeakerTag {
            label,
            uncertain: out.assignment.uncertain,
            degraded,
        })
    }

    /// 票 26：内存账本里已确认的显示名（字幕窗带回后续句子/下一场用）。
    fn known_names(&self) -> Vec<KnownSpeaker> {
        let d = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        d.known_names()
            .into_iter()
            .map(|(label, name)| KnownSpeaker {
                label,
                name,
                source: "user",
            })
            .collect()
    }

    /// 票 26：用户在历史页改名后同步到内存账本；失败（未知标签 / 重名 / 已并入）不向界面报错——
    /// 库里的改名已经成功，账本只影响之后的字幕显示，下一次标注/刷新会自然收敛。
    fn apply_user_rename(&self, label: &str, name: Option<&str>) {
        let mut d = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = d.apply_user_rename(label, name, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_diar::{DiarConfig, DiarLevel, ExtractError, MockExtractor};

    const SECS_1: usize = 48_000; // 3 秒：新说话人至少要 3 秒（min_new_speaker_secs）

    #[test]
    fn off_level_does_not_label_and_low_level_labels_peer() {
        let off =
            DiarTagger::new(Diarizer::new(DiarConfig::for_level(DiarLevel::Off), None).unwrap());
        assert_eq!(off.tag(1, &[0.1; 16_000]), None);
        let low =
            DiarTagger::new(Diarizer::new(DiarConfig::for_level(DiarLevel::Low), None).unwrap());
        let a = low.tag(1, &[0.1; 16_000]).unwrap();
        let b = low.tag(2, &[0.1; 16_000]).unwrap();
        assert_eq!(a, b, "low 档对方固定同一标签");
        assert!(!a.is_empty());
        // low 档是用户选的，不算降级
        assert_eq!(low.tag_ex(3, &[0.1; 16_000]).unwrap().degraded, None);
    }

    /// X-20：设置显示名后 `tag()` 仍返回稳定 label（`spkN`），不是显示名。
    #[test]
    fn tag_returns_label_even_when_display_name_is_set() {
        let mut d = Diarizer::new(
            DiarConfig::for_level(DiarLevel::High),
            Some(Box::new(
                MockExtractor::new(4).with_fallback(vec![1.0, 0.0, 0.0, 0.0]),
            )),
        )
        .unwrap();
        let first = d.process_peer(1, &[0.1; SECS_1]);
        let key = first.key.unwrap();
        d.apply(
            ptt_diar::Action::Rename {
                key,
                name: "小王".into(),
            },
            10,
        )
        .unwrap();
        let t = DiarTagger::new(d);
        let tag = t.tag(2, &[0.1; SECS_1]).unwrap();
        assert!(tag.starts_with("spk"), "返回 label 而非显示名：{tag}");
    }

    /// 票 26：用户改名同步进内存账本，`speakers_known` 能读回；恢复默认称呼后读不到。
    #[test]
    fn user_rename_feeds_known_names_and_can_be_cleared() {
        let t = DiarTagger::new(
            Diarizer::new(
                DiarConfig::for_level(DiarLevel::High),
                Some(Box::new(
                    MockExtractor::new(4).with_fallback(vec![1.0, 0.0, 0.0, 0.0]),
                )),
            )
            .unwrap(),
        );
        let tag = t.tag_ex(1, &[0.1; SECS_1]).unwrap();
        assert!(t.known_names().is_empty(), "未命名时没有已知名字");
        t.apply_user_rename(&tag.label, Some("王经理"));
        assert_eq!(
            t.known_names(),
            vec![KnownSpeaker {
                label: tag.label.clone(),
                name: "王经理".into(),
                source: "user",
            }]
        );
        t.apply_user_rename(&tag.label, None);
        assert!(t.known_names().is_empty(), "恢复默认称呼后不再带回");
        // 未知标签（不是 spkN）忽略，不影响已经有的名字。
        t.apply_user_rename("unknown", Some("x"));
        assert!(t.known_names().is_empty());
    }

    /// P3-v2-05-3：Full 模式（带提取器）下标签随说话人变化，且首句确定、灰区/太短句标不确定。
    #[test]
    fn full_mode_distinguishes_speakers_and_flags_short_segments_uncertain() {
        let ex = MockExtractor::new(4)
            .with_tag(1, vec![1.0, 0.0, 0.0, 0.0])
            .with_tag(2, vec![0.0, 1.0, 0.0, 0.0]);
        let t = DiarTagger::new(
            Diarizer::new(DiarConfig::for_level(DiarLevel::High), Some(Box::new(ex))).unwrap(),
        );
        let mut a = vec![0.0_f32; SECS_1];
        a[0] = 1.0;
        let mut b = vec![0.0_f32; SECS_1];
        b[0] = 2.0;
        let ta = t.tag_ex(1, &a).unwrap();
        let tb = t.tag_ex(2, &b).unwrap();
        assert_ne!(ta.label, tb.label, "两个人两个标签");
        assert!(!ta.uncertain);
        assert_eq!(ta.degraded, None);
        // 太短（<0.8s）沿用上一说话人并标不确定
        let short = t.tag_ex(3, &[0.1; 4_000]).unwrap();
        assert_eq!(short.label, tb.label);
        assert!(short.uncertain);
    }

    /// V2-07：连续提取失败 → 降级只提示一次；高档位却没有提取器 → 第一次就提示一次。
    #[test]
    fn runtime_degrade_is_reported_exactly_once() {
        let mut ex = MockExtractor::new(4);
        for _ in 0..3 {
            ex.push_err(ExtractError::Failed("x"));
        }
        let t = DiarTagger::new(
            Diarizer::new(DiarConfig::for_level(DiarLevel::High), Some(Box::new(ex))).unwrap(),
        );
        let seen: Vec<_> = (1..=6)
            .map(|i| t.tag_ex(i, &[0.1; SECS_1]).unwrap().degraded)
            .collect();
        assert_eq!(
            seen.iter().filter(|d| d.is_some()).count(),
            1,
            "只提示一次：{seen:?}"
        );
        assert_eq!(seen.iter().flatten().next(), Some(&"extract_failures"));

        let none =
            DiarTagger::new(Diarizer::new(DiarConfig::for_level(DiarLevel::High), None).unwrap());
        assert_eq!(
            none.tag_ex(1, &[0.1; SECS_1]).unwrap().degraded,
            Some("extractor_unavailable")
        );
        assert_eq!(none.tag_ex(2, &[0.1; SECS_1]).unwrap().degraded, None);
    }
}
