use super::*;

// ───────────── ⑦ 静噪与前导 ─────────────

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
}

#[test]
fn ptt_ux_squelch_floor_is_deterministic_and_near_target_level() {
    let mut a = NoiseSource::new(7, -80.0);
    let mut b = NoiseSource::new(7, -80.0);
    let mut x = vec![0.0; 48_000];
    let mut y = vec![0.0; 48_000];
    a.fill(&mut x);
    b.fill(&mut y);
    assert_eq!(x, y, "同种子可复现");
    let target = dbfs_to_amp(-80.0);
    let r = rms(&x);
    assert!((r / target - 1.0).abs() < 0.1, "rms={r} target={target}");
    assert!(
        x.iter().any(|s| *s != 0.0),
        "底噪不是全 0，会议软件噪声门不会反复开合"
    );
}

#[test]
fn ptt_ux_squelch_idle_block_has_equal_channels() {
    let mut n = NoiseSource::new(1, -80.0);
    let b = idle_block(&mut n, 480, 2);
    assert_eq!(b.len(), 960);
    assert!(b.chunks(2).all(|f| f[0] == f[1]));
}

#[test]
fn ptt_ux_lead_in_200ms_comfort_noise_then_fade_in() {
    let sr = 48_000;
    let speech = vec![0.5_f32; sr / 2];
    let out = prepare_utterance(&speech, sr as u32, 200, 3);
    let lead = sr * 200 / 1000;
    assert_eq!(out.len(), lead + speech.len());
    // 前导：非全 0（舒适噪声），电平远低于语音。
    let lead_rms = rms(&out[..lead]);
    assert!(lead_rms > 0.0);
    assert!((lead_rms / dbfs_to_amp(COMFORT_DBFS) - 1.0).abs() < 0.1);
    // 语音前 50ms 线性淡入：起点接近 0，淡入结束后恢复原幅度。
    let fade = sr * FADE_IN_MS as usize / 1000;
    assert!(out[lead].abs() < 1e-3);
    assert!(out[lead + fade / 2] < 0.5 && out[lead + fade / 2] > 0.1);
    assert!(out[lead + fade..].iter().all(|s| (*s - 0.5).abs() < 1e-6));
}

#[test]
fn ptt_ux_lead_in_zero_ms_only_fades_speech() {
    let out = prepare_utterance(&[1.0; 4800], 48_000, 0, 1);
    assert_eq!(out.len(), 4800);
    assert!(out[0].abs() < 1e-6);
}

// ───────────── ⑧ BlackHole 被读 ─────────────

#[test]
fn ptt_ux_vmic_in_use_reports_reading_only_once() {
    let mut w = VmicWatcher::new();
    assert_eq!(
        w.observe(0, VmicProbe::InUse, false),
        Some(VmicHint::Reading)
    );
    assert_eq!(w.observe(1_000, VmicProbe::InUse, false), None);
    assert_eq!(w.current(), Some(VmicHint::Reading));
}

#[test]
fn ptt_ux_vmic_not_read_needs_grace_period() {
    let mut w = VmicWatcher::new();
    assert_eq!(w.observe(0, VmicProbe::NotInUse, false), None);
    assert_eq!(
        w.observe(NOT_READ_GRACE_MS - 1, VmicProbe::NotInUse, false),
        None
    );
    assert_eq!(
        w.observe(NOT_READ_GRACE_MS, VmicProbe::NotInUse, false),
        Some(VmicHint::NotReadYet)
    );
    assert_eq!(
        w.observe(NOT_READ_GRACE_MS + 5, VmicProbe::NotInUse, false),
        None
    );
    // 有人开始读：回到 Reading，并重新计时。
    assert_eq!(
        w.observe(30_000, VmicProbe::InUse, false),
        Some(VmicHint::Reading)
    );
}

#[test]
fn ptt_ux_vmic_unknown_or_own_stream_makes_no_claim() {
    let mut w = VmicWatcher::new();
    for p in [VmicProbe::Unsupported, VmicProbe::Failed] {
        assert_eq!(w.observe(0, p, false), None);
    }
    // 本进程自己的输出流打开时，“在运行”无法归因，不得宣称“在被读”。
    assert_eq!(w.observe(0, VmicProbe::InUse, true), None);
    assert_eq!(w.current(), None);
    // 本进程流打开时的 NotInUse 也不计入“没人读”的计时。
    assert_eq!(w.observe(100_000, VmicProbe::NotInUse, true), None);
    assert_eq!(w.observe(100_001, VmicProbe::NotInUse, false), None);
}

#[test]
fn ptt_ux_vmic_hint_keys_are_distinct() {
    assert_ne!(
        VmicHint::Reading.text_key(),
        VmicHint::NotReadYet.text_key()
    );
    assert!(VmicHint::Reading.text_key().starts_with("vmic."));
}

// ───────────── ④ 今日日期（注入 prompt） ─────────────

#[test]
fn ptt_ux_today_civil_date_with_offset_and_leap_years() {
    use crate::ptt_ux::today::civil_date;
    assert_eq!(civil_date(0, 0), "1970-01-01");
    assert_eq!(civil_date(1_582_934_400, 0), "2020-02-29", "闰日");
    assert_eq!(civil_date(1_582_934_400 + 86_399, 0), "2020-02-29");
    assert_eq!(civil_date(1_582_934_400 + 86_400, 0), "2020-03-01");
    // 本地时区偏移：UTC 23:30 在东八区已是次日。
    assert_eq!(
        civil_date(1_582_934_400 + 23 * 3600 + 1800, 480),
        "2020-03-01"
    );
    assert_eq!(civil_date(1_582_934_400 + 3600, -480), "2020-02-28");
    assert_eq!(civil_date(-86_400, 0), "1969-12-31");
}

// ───────────── ⑨ max_record_s（LA-2 废止为历史键位）─────────────
#[test]
fn ptt_ux_max_record_key_is_retained_for_compat() {
    // LA-2：录音无时长上限，`speak.max_record_s` 仅保留键位作历史/迁移兼容，不再进 `StepCfg`。
    let cfg = crate::config::Config::default();
    assert_eq!(cfg.get_i64("speak.max_record_s"), Some(90));
    assert!(include_str!("../../../../../spec/config.schema.json").contains("\"max_record_s\""));
}

// ───────────── ux-principles §6 误操作保护清单：逐项用例 ─────────────
// 1 撤回窗口（Esc）→ ptt_ux_undo_esc_*；2 确认面板（回车/⌃⌥Y）→ ptt_ux_confirm_keys_*；
// 3 紧急停声（⌃⌥X）→ ptt_ux_panic_*；4 按错语言非模态提示 → 下；5 串音保护 → ptt_ux_crosstalk_*；
// 6 数字校验 → ptt_ux_number_*；7 live+自动发送二次确认 → 下；8 清空上下文可撤销 → 下；9 清除数据确认词 → 下。

#[test]
fn ptt_ux_protect_wrong_language_is_hint_only_never_auto_switch() {
    let mine = Lang::new("zh");
    let heard = Lang::new("en");
    let hint = check_spoken_lang(&mine, &heard, 12).expect("语种不符应提示");
    assert_eq!(hint.expected, mine);
    assert_eq!(hint.detected, heard);
    const { assert!(!LANG_AUTO_SWITCH, "只提示，不自动切换语言") };
    // 相符 / 区域变体 / 文本过短 / 未知：不提示。
    assert!(check_spoken_lang(&mine, &Lang::new("zh-CN"), 12).is_none());
    assert!(check_spoken_lang(&mine, &heard, 2).is_none());
    assert!(check_spoken_lang(&mine, &Lang::new(""), 12).is_none());
    // 冷却：30s 内只弹一次，且是非模态提示（不是 Action，没有阻塞出口）。
    let mut g = LangHintGate::new();
    assert!(g.should_show(0));
    assert!(!g.should_show(LANG_HINT_COOLDOWN_MS - 1));
    assert!(g.should_show(LANG_HINT_COOLDOWN_MS));
}

#[test]
fn ptt_ux_protect_live_plus_auto_send_needs_ack() {
    assert_eq!(
        validate_live_auto(Trigger::Live, false, false),
        Err(LiveAutoBlocked::NeedsAck)
    );
    assert!(validate_live_auto(Trigger::Live, false, true).is_ok());
    assert!(validate_live_auto(Trigger::Live, true, false).is_ok());
    assert!(validate_live_auto(Trigger::Hold, false, false).is_ok());
    assert!(validate_live_auto(Trigger::Toggle, false, false).is_ok());
}

#[test]
fn ptt_ux_protect_clear_context_is_undoable_within_window() {
    let mut g = ContextClearGuard::new();
    assert!(!g.can_undo(0));
    g.record_clear(1_000, vec![3, 4, 5]);
    assert!(g.can_undo(1_000 + CONTEXT_UNDO_MS));
    assert_eq!(g.undo(2_000), Some(vec![3, 4, 5]));
    assert_eq!(g.undo(2_001), None, "只能撤销一次");
    g.record_clear(0, vec![9]);
    assert_eq!(g.undo(CONTEXT_UNDO_MS + 1), None, "过期不可撤销");
}

#[test]
fn ptt_ux_protect_erase_requires_confirm_word() {
    use crate::privacy::{needs_confirm_word, EraseItem, CONFIRM_WORD};
    assert!(!CONFIRM_WORD.is_empty());
    assert!(needs_confirm_word(&[EraseItem::HistoryAndMinutes]));
    assert!(needs_confirm_word(&[EraseItem::Settings]));
    assert!(
        !needs_confirm_word(&[EraseItem::AudioCache, EraseItem::UsageStats]),
        "可再生项不需要确认词"
    );
}
