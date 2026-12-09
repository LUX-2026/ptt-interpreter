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
        let patch = serde_json::json!({ "device": { "detected_tier": detected.tier.as_str() } });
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
