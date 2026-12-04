//! diar 测试：配置默认值/校验/档位。

use super::*;

// ---------- 配置 ----------

#[test]
fn diar_config_defaults_are_calibrated_by_t0027() {
    // T-0027：CAM++ 在 AliMeeting/AISHELL-4 抽样上的标定值（原 FluidAudio 初值 0.65/0.45/1.0s/0.40/0.65 过松）。
    let c = DiarConfig::default();
    assert_eq!(c.assign_distance, 0.50);
    assert_eq!(c.update_distance, 0.40);
    assert_eq!(c.min_update_secs, 2.0);
    assert_eq!(c.min_new_speaker_secs, 3.0);
    assert_eq!(c.min_embed_secs, 0.8);
    assert_eq!(c.merge_distance, 0.30);
    assert_eq!(c.offline_cut_distance, 0.55);
    assert_eq!(c.raw_keep, 50);
    assert_eq!(c.name_score, 0.62);
    assert_eq!(c.name_gap, 0.08);
    assert_eq!(DiarConfig::for_level(DiarLevel::Mid).max_speakers, 6);
    assert_eq!(DiarConfig::for_level(DiarLevel::Low).max_speakers, 2);
    assert!(c.validate().is_ok());
}

#[test]
fn diar_config_validate_rejects_bad_values() {
    let c = DiarConfig {
        assign_distance: f32::NAN,
        ..DiarConfig::default()
    };
    assert_eq!(
        c.validate(),
        Err(DiarError::InvalidConfig("assign_distance"))
    );
    let c = DiarConfig {
        max_speakers: 0,
        ..DiarConfig::default()
    };
    assert_eq!(c.validate(), Err(DiarError::InvalidConfig("max_speakers")));
    let c = DiarConfig {
        centroid_keep: 1.5,
        ..DiarConfig::default()
    };
    assert!(c.validate().is_err());
    let c = DiarConfig {
        dim: Some(0),
        ..DiarConfig::default()
    };
    assert!(IncrementalClusterer::new(c).is_err());
}

#[test]
fn diar_level_parse_and_backfill_schedule() {
    assert_eq!(DiarLevel::parse("high"), Some(DiarLevel::High));
    assert_eq!(DiarLevel::parse("off"), Some(DiarLevel::Off));
    assert_eq!(DiarLevel::parse("x"), None);
    assert!(backfill_due(DiarLevel::High, 15, 1.0, false));
    assert!(backfill_due(DiarLevel::High, 1, 60.0, false));
    assert!(!backfill_due(DiarLevel::High, 3, 10.0, true));
    assert!(backfill_due(DiarLevel::Mid, 2, 5.0, true));
    assert!(!backfill_due(DiarLevel::Mid, 2, 5.0, false));
    assert!(backfill_due(DiarLevel::Mid, 0, 120.0, false));
    assert!(!backfill_due(DiarLevel::Low, 99, 999.0, true));
    assert!(!backfill_due(DiarLevel::Off, 99, 999.0, true));
    assert!(!backfill_due(DiarLevel::High, 0, f32::NAN, false));
}
