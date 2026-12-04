//! 快捷操作：会议开始时套用场景。

use super::*;

// ───────────── 会议开始时套用场景 ─────────────

#[test]
fn quick_run_scene_on_start_applies_before_session_and_missing_target_is_ignored() {
    let r = rig();
    let (s, _) = r
        .state
        .scene_save(&crate::quick::SceneSaveArgs {
            name: Some("大会".into()),
            ..Default::default()
        })
        .unwrap();
    r.patch(json!({"subtitle": {"font_size": 30}, "scene_on_start": s.id}));
    let (_, a, note) = r.state.session_start_noted().unwrap();
    assert_eq!(
        note,
        OnStart::Applied {
            name: "大会".into()
        }
    );
    assert_eq!(
        r.cfg().get_i64("subtitle.font_size"),
        Some(20),
        "开会前先套用"
    );
    let ev = has_scene_event(&a).unwrap();
    assert!(ev.receipt.is_some());
    // 回执可撤销
    let (_, _) = r.state.quick_undo(ev.receipt.unwrap().op_id).unwrap();
    assert_eq!(r.cfg().get_i64("subtitle.font_size"), Some(30));
    r.state.session_end();
    // "last"：套回上次场景（当前配置未被改动时）
    r.patch(json!({"subtitle": {"font_size": 20}, "scene_on_start": "last", "last_scene": s.id}));
    let (_, _, note) = r.state.session_start_noted().unwrap();
    assert!(matches!(note, OnStart::Applied { .. }));
    r.state.session_end();
    // 目标不存在：忽略，会议照常开始
    r.patch(json!({"scene_on_start": "ghost"}));
    let (_, _, note) = r.state.session_start_noted().unwrap();
    assert_eq!(note, OnStart::Missing);
    assert!(r.state.meeting_active());
    r.state.session_end();
    // 默认（空串）不套用
    r.patch(json!({"scene_on_start": ""}));
    let (_, a, note) = r.state.session_start_noted().unwrap();
    assert_eq!(note, OnStart::None);
    assert!(has_scene_event(&a).is_none());
}

#[test]
fn quick_run_scene_on_start_last_keeps_unsaved_tweaks_instead_of_overwriting() {
    let r = rig();
    let (s, _) = r
        .state
        .scene_save(&crate::quick::SceneSaveArgs {
            name: Some("大会".into()),
            ..Default::default()
        })
        .unwrap();
    // 会后手动调了字号：当前场景“已改动”
    r.patch(json!({"subtitle": {"font_size": 30}, "scene_on_start": "last", "last_scene": s.id}));
    let (_, a, note) = r.state.session_start_noted().unwrap();
    assert_eq!(note, OnStart::KeptDirty);
    assert_eq!(r.cfg().get_i64("subtitle.font_size"), Some(30), "不覆盖");
    assert!(has_scene_event(&a).is_none_or(|e| e.receipt.is_none()));
    assert!(r.state.meeting_active());
    r.state.session_end();
    // 白话 toast
    let t = r.run("cmd.session.start").toast.unwrap().text;
    assert!(t.contains("未保存的调整") && t.contains("保持不变"), "{t}");
    r.state.session_end();
    // 显式指定场景 id 时照常套用（不受“已改动”影响）
    r.patch(json!({"scene_on_start": s.id}));
    let (_, _, note) = r.state.session_start_noted().unwrap();
    assert!(matches!(note, OnStart::Applied { .. }));
}

#[test]
fn on_start_text_distinguishes_every_outcome_and_failed_is_not_called_missing() {
    let all = [
        on_start_text(&OnStart::None),
        on_start_text(&OnStart::Applied { name: "甲".into() }),
        on_start_text(&OnStart::Missing),
        on_start_text(&OnStart::KeptDirty),
        on_start_text(&OnStart::Failed),
    ];
    let mut dedup = all.to_vec();
    dedup.sort();
    dedup.dedup();
    assert_eq!(dedup.len(), all.len(), "每种结果一句不同的话");
    assert!(all[2].contains("不在了"));
    assert!(!all[4].contains("不在了"), "套用失败不该说“场景已不在了”");
    assert!(all[4].contains("没能套用"));
}

#[test]
fn quick_run_lang_swap_with_same_languages_says_so_instead_of_failing() {
    let r = rig();
    r.patch(json!({"lang": {"peer": "zh", "mine": "zh"}}));
    let run = r.run("cmd.lang.swap");
    assert!(run.ok);
    assert!(run.toast.unwrap().text.contains("两边语言相同"));
    assert_eq!(r.cfg().get_str("lang.peer"), Some("zh"), "不动配置");
}

#[test]
fn quick_run_scene_on_start_toast_mentions_scene_and_missing() {
    let r = rig();
    r.patch(json!({"scene_on_start": "ghost"}));
    let t = r.run("cmd.session.start").toast.unwrap().text;
    assert!(t.contains("不在了"), "{t}");
    r.state.session_end();
    r.patch(json!({"scene_on_start": "builtin.fast"}));
    let run = r.run("cmd.session.start");
    let t = run.toast.unwrap();
    assert!(t.text.contains("「快速发言」"));
    assert!(t.undo.is_some(), "字幕状态栏那一行带 [撤销]");
}
