//! 启动档位探测（A/B/C 档位判定，见 `spec/audio-pipeline/02-synthesis-tts.md`）。
//!
//! 启动时按芯片架构 + 物理内存探测一次，结果写 `device.detected_tier`（展示/诊断用，设置页只读展示），
//! 不覆盖用户手动档位 `perf.tier_override`。探测失败一律 C 档（只降不升）。
//! 结构化日志字段 `event`/`state`/`source` 均在 `logging::ALLOWED_FIELDS` 白名单内。

use ptt_capability::{detect_tier, DetectedTier, HardwareInfo, OsVersion, TierRules};

use super::config_svc::ConfigService;

/// 探测一次并把档位写进配置；返回判定结果。
/// 写配置失败不阻塞启动（记 warn，下次启动再写）。
///
/// 系统低于 15.0 时**只记一条**诊断日志（`E_OS_TOO_OLD`，含实际版本号），不弹窗、不阻断：
/// 版本门禁只有 `Info.plist` 的 `LSMinimumSystemVersion`（spec/errors.md）。
pub fn record_startup_tier(config: &ConfigService, hw: &HardwareInfo) -> DetectedTier {
    let cfg = config.get();
    if !hw.os.supported() {
        tracing::warn!(
            target: "ptt::app",
            event = "os_too_old",
            code = "E_OS_TOO_OLD",
            "macOS {}.{}.{} is below the minimum supported {}.{}.{}; continuing without blocking",
            hw.os.major,
            hw.os.minor,
            hw.os.patch,
            OsVersion::MIN_SUPPORTED.major,
            OsVersion::MIN_SUPPORTED.minor,
            OsVersion::MIN_SUPPORTED.patch
        );
    }
    let detected = detect_tier(hw, &TierRules::from_config(&cfg));
    tracing::info!(
        target: "ptt::app",
        event = "tts_tier",
        state = detected.tier.as_str(),
        source = detected.basis.as_str(),
        "startup tier"
    );
    if cfg.get_str("device.detected_tier") != Some(detected.tier.as_str()) {
        let mut patch =
            serde_json::json!({ "device": { "detected_tier": detected.tier.as_str() } });
        // §4：首次探测才能真正应用「A/B 8 轮、C 5 轮」——schema 默认只能写一个值，档位默认此前
        // 只喂给报告。只在这个时刻、且存储值仍是 schema 默认（8/1200，= 用户没设过）时补写；
        // 用户改过的值原样保留。写入后文件即生效值，读时不再覆盖。
        let defaults = ptt_core::Config::default();
        let default_turns = defaults.get_i64("llm.tasks.translate.ctx_turns");
        let default_chars = defaults.get_i64("llm.tasks.translate.ctx_max_chars");
        let tier_c = detected.tier.as_str() == "C";
        let tier_turns = ptt_core::config::context_turns_for_tier(tier_c);
        let tier_chars = ptt_core::config::derive_context_chars(tier_turns);
        let tier_turns = i64::try_from(tier_turns).unwrap_or_default();
        let tier_chars = i64::try_from(tier_chars).unwrap_or_default();
        if cfg.get_i64("llm.tasks.translate.ctx_turns") == default_turns
            && cfg.get_i64("llm.tasks.translate.ctx_max_chars") == default_chars
            && (Some(tier_turns) != default_turns || Some(tier_chars) != default_chars)
        {
            patch["llm"] = serde_json::json!({
                "tasks": { "translate": {
                    "ctx_turns": tier_turns,
                    "ctx_max_chars": tier_chars,
                } }
            });
        }
        if let Err(e) = config.set_patch(&patch) {
            tracing::warn!(target: "ptt::app", code = ?e.code, "record detected_tier failed");
        }
    }
    detected
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use ptt_capability::{Chip, OsVersion, Tier, TierProbeBasis};
    use ptt_core::{Chain, Lang, UtteranceId};
    use ptt_translate::prompt::{build_request, PromptOptions};
    use ptt_translate::ContextTurn;

    fn hw(chip: Chip, gb: u64) -> HardwareInfo {
        HardwareInfo {
            chip,
            cores: 8,
            ram_bytes: gb << 30,
            os: OsVersion::MIN_SUPPORTED,
        }
    }

    fn stored(c: &ConfigService) -> Option<String> {
        c.get().get_str("device.detected_tier").map(str::to_owned)
    }

    fn stored_number(c: &ConfigService, path: &str) -> Option<i64> {
        c.get().get_i64(path)
    }

    /// 用当前配置的生效值组装一次请求，返回上下文轮数（请求装配点与生产一致）。
    fn request_context_len(c: &ConfigService) -> usize {
        let cfg = c.get();
        let turns =
            usize::try_from(cfg.get_i64("llm.tasks.translate.ctx_turns").expect("轮数")).unwrap();
        let chars = usize::try_from(
            cfg.get_i64("llm.tasks.translate.ctx_max_chars")
                .expect("字符预算"),
        )
        .unwrap();
        let history: Vec<ContextTurn> = (0..12)
            .map(|i| ContextTurn {
                speaker: None,
                src: format!("第{i}句原文"),
                dst: format!("第{i}句译文"),
            })
            .collect();
        let o = PromptOptions {
            context_turns: Some(turns),
            context_max_chars: Some(chars),
            ..Default::default()
        };
        build_request(
            UtteranceId(1),
            Chain::Listen,
            Lang::new("en"),
            Lang::new("zh"),
            "现在这句",
            None,
            &history,
            &o,
        )
        .context
        .len()
    }

    #[test]
    fn writes_detected_tier_by_chip_and_ram() {
        for (chip, gb, want) in [
            (Chip::AppleSilicon, 32, "A"),
            (Chip::AppleSilicon, 16, "A"),
            (Chip::AppleSilicon, 8, "B"),
            (Chip::AppleSilicon, 4, "C"),
            (Chip::Intel, 32, "C"),
        ] {
            let c = ConfigService::memory();
            let d = record_startup_tier(&c, &hw(chip, gb));
            assert_eq!(d.tier.as_str(), want, "{chip:?} {gb}GB");
            assert_eq!(stored(&c).as_deref(), Some(want), "{chip:?} {gb}GB");
        }
    }

    #[test]
    fn probe_failure_is_c_and_never_upgrades() {
        let c = ConfigService::memory();
        let d = record_startup_tier(&c, &hw(Chip::AppleSilicon, 0));
        assert_eq!((d.tier, d.basis), (Tier::C, TierProbeBasis::ProbeFailed));
        assert_eq!(stored(&c).as_deref(), Some("C"));
    }

    #[test]
    fn never_touches_user_override() {
        let c = ConfigService::memory();
        c.set_patch(&serde_json::json!({ "perf": { "tier_override": "C" } }))
            .unwrap();
        record_startup_tier(&c, &hw(Chip::AppleSilicon, 32));
        assert_eq!(stored(&c).as_deref(), Some("A"));
        assert_eq!(c.get().get_str("perf.tier_override"), Some("C"));
    }

    /// CTX-2：新装探测到 C 档时，存储值从 schema 默认 8/1200 改为 5/750，
    /// 请求只带最近 5 轮（每句 ≤150 字，5 轮合计 ≤750）。
    #[test]
    fn fresh_install_tier_c_stores_five_turns_and_750_chars() {
        let c = ConfigService::memory();
        assert_eq!(
            stored_number(&c, "llm.tasks.translate.ctx_turns"),
            Some(8),
            "前置：新装是 schema 默认 8"
        );
        record_startup_tier(&c, &hw(Chip::AppleSilicon, 4));
        assert_eq!(stored(&c).as_deref(), Some("C"));
        assert_eq!(stored_number(&c, "llm.tasks.translate.ctx_turns"), Some(5));
        assert_eq!(
            stored_number(&c, "llm.tasks.translate.ctx_max_chars"),
            Some(750)
        );
        assert_eq!(request_context_len(&c), 5);
    }

    /// 新装探测到 A 档：保持 8/1200，请求带 8 轮。
    #[test]
    fn fresh_install_tier_a_stores_eight_turns_and_1200_chars() {
        let c = ConfigService::memory();
        record_startup_tier(&c, &hw(Chip::AppleSilicon, 32));
        assert_eq!(stored(&c).as_deref(), Some("A"));
        assert_eq!(stored_number(&c, "llm.tasks.translate.ctx_turns"), Some(8));
        assert_eq!(
            stored_number(&c, "llm.tasks.translate.ctx_max_chars"),
            Some(1200)
        );
        assert_eq!(request_context_len(&c), 8);
    }

    /// 守卫：用户已经改过的值（不等于 schema 默认）不被探测覆盖。
    #[test]
    fn user_modified_context_survives_the_probe() {
        let c = ConfigService::memory();
        c.set_patch(&serde_json::json!({
            "llm": { "tasks": { "translate": { "ctx_turns": 12, "ctx_max_chars": 900 } } }
        }))
        .unwrap();
        record_startup_tier(&c, &hw(Chip::AppleSilicon, 4));
        assert_eq!(stored_number(&c, "llm.tasks.translate.ctx_turns"), Some(12));
        assert_eq!(
            stored_number(&c, "llm.tasks.translate.ctx_max_chars"),
            Some(900)
        );
    }

    /// 守卫：档位没变时探测不再写上下文（幂等，不会把用户后来改的值改回去）。
    #[test]
    fn unchanged_tier_does_not_rewrite_context() {
        let c = ConfigService::memory();
        record_startup_tier(&c, &hw(Chip::AppleSilicon, 4));
        c.set_patch(&serde_json::json!({
            "llm": { "tasks": { "translate": { "ctx_turns": 12, "ctx_max_chars": 900 } } }
        }))
        .unwrap();
        record_startup_tier(&c, &hw(Chip::AppleSilicon, 4));
        assert_eq!(stored_number(&c, "llm.tasks.translate.ctx_turns"), Some(12));
        assert_eq!(
            stored_number(&c, "llm.tasks.translate.ctx_max_chars"),
            Some(900)
        );
    }

    /// 版本门禁只在 `LSMinimumSystemVersion`：运行时低于 15.0 只记一条 `E_OS_TOO_OLD` warn，
    /// 不弹窗、不阻断；档位仍照常写盘（此处按保守 C，但启动继续）。
    #[test]
    fn old_os_logs_exactly_one_version_warning_and_keeps_running() {
        use std::io::Write;
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl Write for Buf {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
            type Writer = Buf;
            fn make_writer(&'a self) -> Buf {
                self.clone()
            }
        }

        let buf = Buf(Arc::default());
        let sub = tracing_subscriber::fmt()
            .with_writer(buf.clone())
            .with_ansi(false)
            .finish();
        let c = ConfigService::memory();
        let old = HardwareInfo {
            chip: Chip::AppleSilicon,
            cores: 8,
            ram_bytes: 16 << 30,
            os: OsVersion::new(14, 6, 0),
        };
        let d = tracing::subscriber::with_default(sub, || record_startup_tier(&c, &old));
        assert_eq!((d.tier, d.basis), (Tier::C, TierProbeBasis::ProbeFailed));
        assert_eq!(stored(&c).as_deref(), Some("C"), "启动继续，档位照常写盘");
        let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert_eq!(log.matches("E_OS_TOO_OLD").count(), 1, "{log}");
        let have = format!("{}.{}.{}", old.os.major, old.os.minor, old.os.patch);
        assert!(log.contains(&have), "要带实际版本号 {have}：{log}");
        assert!(log.contains("15.0.0"), "要带最低支持版本：{log}");
    }

    #[test]
    fn supported_os_logs_no_version_warning() {
        use std::io::Write;
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl Write for Buf {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
            type Writer = Buf;
            fn make_writer(&'a self) -> Buf {
                self.clone()
            }
        }

        let buf = Buf(Arc::default());
        let sub = tracing_subscriber::fmt()
            .with_writer(buf.clone())
            .with_ansi(false)
            .finish();
        let c = ConfigService::memory();
        tracing::subscriber::with_default(sub, || {
            record_startup_tier(&c, &hw(Chip::AppleSilicon, 16))
        });
        let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(!log.contains("E_OS_TOO_OLD"), "15.0+ 不得有版本告警：{log}");
    }
}
