//! 快捷操作：开关、语言、字号、会话、旁听等命令。

use super::*;

// ───────────── 开关 / 语言 / 字号 ─────────────

#[test]
fn quick_run_lang_swap_toggles_font_and_subtitle_show_with_undo() {
    let r = rig();
    let run = r.run_full("cmd.lang.swap");
    assert_eq!(
        (r.cfg().get_str("lang.peer"), r.cfg().get_str("lang.mine")),
        (Some("zh"), Some("en"))
    );
    let t = run.result.toast.unwrap();
    assert_eq!(t.undo.as_ref().unwrap().kind, ReceiptKind::LangSwap);
    assert!(t.text.contains("翻译上下文"));
    r.run("cmd.undo_last");
    assert_eq!(
        (r.cfg().get_str("lang.peer"), r.cfg().get_str("lang.mine")),
        (Some("en"), Some("zh"))
    );

    // 听译文
    let on = r.run("toggle.listen_voice");
    assert_eq!(r.cfg().get_bool("listen.voice"), Some(true));
    assert!(on.toast.as_ref().unwrap().text.contains("开") && on.toast.unwrap().undo.is_some());
    r.run("toggle.listen_voice");
    assert_eq!(r.cfg().get_bool("listen.voice"), Some(false));
    // 发送前确认
    r.run("toggle.speak_confirm");
    assert_eq!(r.cfg().get_bool("speak.confirm"), Some(false));
    assert_eq!(
        r.cfg().get_str("preset"),
        Some("fast"),
        "预设身份不看 listen.enabled（UX-8 默认 false 仍是 careful）；confirm=false 即 fast"
    );
    // 字号：步长 2，14–36 夹住
    r.run("font.inc");
    assert_eq!(r.cfg().get_i64("subtitle.font_size"), Some(22));
    for _ in 0..20 {
        r.run("font.inc");
    }
    assert_eq!(r.cfg().get_i64("subtitle.font_size"), Some(36));
    let top = r.run("font.inc");
    assert!(top.ok && top.toast.unwrap().text.contains("最大"));
    for _ in 0..20 {
        r.run("font.dec");
    }
    assert_eq!(r.cfg().get_i64("subtitle.font_size"), Some(14));
    // 字幕显示三段
    r.run("subtitle.show.trans");
    assert_eq!(r.cfg().get_str("subtitle.show"), Some("trans"));
    assert!(!r.run("subtitle.show.nope").ok);
}

#[test]
fn quick_run_speak_confirm_off_is_blocked_for_unacked_live() {
    let r = rig();
    r.patch(json!({"speak": {"trigger": "live"}}));
    let b = r.run("toggle.speak_confirm");
    assert!(!b.ok && b.open.is_some(), "连续发言不能一键关确认，给出路");
    assert_eq!(r.cfg().get_bool("speak.confirm"), Some(true));
}

// ───────────── 会话 / 旁听 / 其它命令 ─────────────

#[test]
fn quick_run_session_start_end_is_one_click_with_summary_and_resume_by_starting_again() {
    let r = rig();
    let start = r.run("cmd.session.start");
    assert!(start.ok && r.state.meeting_active());
    // 重复开始：幂等提示
    assert!(r
        .run("cmd.session.start")
        .toast
        .unwrap()
        .text
        .contains("已在进行"));
    // 一次点击就结束（会议会保存，不丢数据）：不再要求二次确认，并给“本场已保存”一行
    let done = r.run_full("cmd.session.end");
    assert!(done.result.ok && done.result.needs_confirm.is_none());
    assert!(!r.state.meeting_active(), "一次点击即结束");
    assert!(done.result.toast.unwrap().text.starts_with("本场已保存"));
    // 旧版带 confirmed 的调用仍兼容（被忽略）
    r.run("cmd.session.start");
    let legacy = r
        .state
        .quick_run("cmd.session.end", Some(&json!({"confirmed": true})));
    assert!(legacy.result.ok && !r.state.meeting_active());
    // “再开一场”= 再次开始：历史里是新的一场，沿用刚才的设置
    let cfg_before = r.cfg();
    assert!(r.run("cmd.session.start").ok && r.state.meeting_active());
    assert_eq!(r.cfg(), cfg_before, "再开一场不改设置");
    r.run("cmd.session.end");
    // 没有会议时：白话说明
    assert!(r
        .run("cmd.session.end")
        .toast
        .unwrap()
        .text
        .contains("没有进行中"));
}

#[test]
fn quick_run_mute_and_panic_toasts_come_from_zh_cn_and_are_plain() {
    let r = rig();
    // 没有发言运行时：静音给出路，不是死胡同
    let blocked = r.run("cmd.speak.mute_toggle");
    assert!(!blocked.ok && blocked.open.is_some());
    // 全停：告诉用户怎么恢复（“恢复输出”、再按全停键或说话键），并说明原声也停了
    let p = r.run("cmd.panic");
    assert!(p.ok);
    let text = p.toast.unwrap().text;
    assert!(text.contains("恢复输出") && text.contains("原声"), "{text}");
    // 恢复输出：发言运行时没起来 → 给出路；不是静默无反应
    let u = r.run("cmd.output.unlock");
    assert!(!u.ok && u.open.is_some());
}

#[test]
fn quick_run_listen_recheck_restarts_capture_only_while_listening() {
    let r = rig();
    // 没开会：不用检测，白话说明
    let idle = r.run("cmd.listen.recheck");
    assert!(idle.ok && idle.toast.unwrap().text.contains("不用检测"));
    r.run("cmd.session.start");
    // U-18 / N-1354：记录本身不是「听」消费者，默认消费者全关 → 待命；显式开始旁听才采集。
    assert_eq!(r.state.tray_state().listen, crate::quick::ListenState::Off);
    r.run("cmd.listen.pause_toggle");
    assert_eq!(r.state.tray_state().listen, crate::quick::ListenState::On);
    let run = r.run_full("cmd.listen.recheck");
    assert!(run.result.ok);
    assert!(run.result.toast.unwrap().text.contains("重新检测"));
    // 暂停再继续：回到旁听中，会话还在
    assert_eq!(r.state.tray_state().listen, crate::quick::ListenState::On);
    assert!(r.state.meeting_active());
    // 暂停中不检测
    r.run("cmd.listen.pause_toggle");
    assert!(r
        .run("cmd.listen.recheck")
        .toast
        .unwrap()
        .text
        .contains("不用检测"));
}

#[test]
fn quick_run_scene_update_current_overwrites_scene_and_is_undoable() {
    let r = rig();
    r.state
        .scene_save(&crate::quick::SceneSaveArgs {
            name: Some("线上大会".into()),
            ..Default::default()
        })
        .unwrap();
    let before_size = r.cfg().get_i64("subtitle.font_size").unwrap();
    r.run("font.inc");
    let st = r.state.tray_state();
    assert!(st.scene.dirty, "改了字号：场景有改动");
    let up = r.run_full("scene.update_current");
    assert!(up.result.ok);
    let text = up.result.toast.as_ref().unwrap().text.clone();
    assert!(text.contains("线上大会") && text.contains("更新"), "{text}");
    assert!(!r.state.tray_state().scene.dirty, "更新后不再有改动");
    // 撤销 = 场景内容回到更新前（于是当前设置相对场景又是“有改动”）
    let op = Rig::undo_op(&up.result);
    r.state.quick_undo(op).unwrap();
    // 撤销只还原“场景内容”，当前设置保持用户改过的字号
    assert_eq!(r.cfg().get_i64("subtitle.font_size"), Some(before_size + 2));
    assert!(r.state.tray_state().scene.dirty);
}

#[test]
fn quick_run_scene_update_current_refuses_builtin_and_no_scene_with_a_way_out() {
    let r = rig();
    let none = r.run("scene.update_current");
    assert!(
        !none.ok
            && none
                .open
                .as_ref()
                .is_some_and(|o| o.route == "settings/scenes")
    );
    r.run("scene.builtin.fast");
    r.run("font.inc");
    let b = r.run("scene.update_current");
    assert!(!b.ok, "内置预设只读，不能更新");
}

#[test]
fn quick_run_scene_restore_and_clicking_current_dirty_scene_say_restored() {
    let r = rig();
    r.state
        .scene_save(&crate::quick::SceneSaveArgs {
            name: Some("线上大会".into()),
            ..Default::default()
        })
        .unwrap();
    let size = r.cfg().get_i64("subtitle.font_size").unwrap();
    // 菜单“还原为…”
    r.run("font.inc");
    assert!(r.state.tray_state().scene.dirty);
    let res = r.run("scene.restore");
    assert!(res.ok);
    assert!(res.toast.unwrap().text.starts_with("已还原为「线上大会」"));
    assert_eq!(r.cfg().get_i64("subtitle.font_size"), Some(size));
    assert!(!r.state.tray_state().scene.dirty);
    // 点击已勾选的当前场景（有改动时）= 还原并提示“已还原”
    r.run("font.inc");
    let id = r.state.tray_state().scene.current_id.unwrap();
    let click = r.run(&format!("scene.{id}"));
    assert!(click
        .toast
        .unwrap()
        .text
        .starts_with("已还原为「线上大会」"));
    // 没改动时点当前场景：照旧“没有需要改的”，不谎称已还原
    let again = r.run(&format!("scene.{id}"));
    assert!(again.toast.unwrap().text.contains("没有需要改的"));
}

#[test]
fn quick_run_pause_toggle_cycles_and_panic_and_rehearsal_and_overlay() {
    let r = rig();
    // 无会议时“暂停/继续”入口 = 开始旁听
    r.run("cmd.listen.pause_toggle");
    assert!(r.state.meeting_active());
    r.run("cmd.listen.pause_toggle");
    assert_eq!(
        r.state.tray_state().listen,
        crate::quick::ListenState::Paused
    );
    r.run("cmd.listen.pause_toggle");
    assert_eq!(r.state.tray_state().listen, crate::quick::ListenState::On);
    assert!(r.run("cmd.panic").ok);
    // 演练开关
    assert!(!r.state.tray_state().toggles.rehearsal);
    r.run("cmd.rehearsal.toggle");
    assert!(r.state.tray_state().toggles.rehearsal);
    r.run("cmd.rehearsal.toggle");
    assert!(!r.state.tray_state().toggles.rehearsal);
    assert_eq!(r.cfg().get_bool("ui.rehearsal_done"), Some(true));
    // 字幕显隐经宿主
    assert!(r.state.tray_state().toggles.overlay_visible);
    let h = r.run("cmd.overlay.toggle");
    assert!(h.toast.unwrap().text.contains("关闭") && !r.host.visible.load(Ordering::SeqCst));
    r.run("toggle.subtitle_visible");
    assert!(r.host.visible.load(Ordering::SeqCst));
}

/// W-01：⌃⌥L（`cmd.overlay.unlock`）经宿主打开/显示字幕窗；⌃⌥V（`cmd.read_latest`）无补读缓存时给白话而非静默。
#[test]
fn quick_run_overlay_unlock_and_read_latest() {
    let r = rig();
    let u = r.run("cmd.overlay.unlock");
    assert!(u.ok && r.host.unlocks.load(Ordering::SeqCst) == 1);
    let none = r.run("cmd.read_latest");
    assert!(none.ok && none.toast.is_some_and(|t| t.text.contains("还没有")));
}

/// N-282：托盘「重置字幕窗位置」（`cmd.overlay.reset_pos`）经宿主真实触发复位并显示字幕窗；宿主不支持时给出路而非静默。
#[test]
fn quick_run_overlay_reset_pos_goes_through_the_host() {
    let r = rig();
    r.host.visible.store(false, Ordering::SeqCst);
    let x = r.run("cmd.overlay.reset_pos");
    assert!(x.ok);
    assert_eq!(r.host.resets.load(Ordering::SeqCst), 1);
    assert!(r.host.visible.load(Ordering::SeqCst), "复位同时显示字幕窗");
}

#[test]
fn quick_run_unavailable_items_always_have_a_way_out() {
    let r = rig(); // 没有发言运行时
    for id in ["cmd.speak.mute_toggle", "cmd.replay", "phrase.p1"] {
        let x = r.run(id);
        assert!(!x.ok, "{id}");
        assert!(
            x.toast.is_some_and(|t| !t.text.is_empty()),
            "{id} 要有白话说明"
        );
        assert!(x.open.is_some(), "{id} 要有出路");
    }
    for (id, route) in [
        ("cmd.window.main", "home"),
        ("cmd.window.history", "history"),
        ("cmd.window.settings", "settings"),
        ("cmd.window.scenes", "settings/scenes"),
        ("cmd.window.data", "settings/history"),
    ] {
        let x = r.run(id);
        assert!(
            x.ok && x
                .open
                .as_ref()
                .is_some_and(|o| o.window == "main" && o.route == route),
            "{id}"
        );
    }
    // 票 22：云端降级的两条出路都落到设置单页的「云端实时」组（不是 settings/translate）。
    let cloud = r.run("cmd.window.cloud");
    assert!(
        cloud.ok
            && cloud
                .open
                .as_ref()
                .is_some_and(|o| o.window == "main" && o.route == "settings?section=link-cloud"),
        "cmd.window.cloud 要落到云端组锚点"
    );
    // 没有云腿可重试时，同样给同一条可寻址出路。
    let retry = r.run("cmd.link.retry");
    assert!(!retry.ok && retry.toast.is_some());
    assert!(
        retry
            .open
            .as_ref()
            .is_some_and(|o| o.window == "main" && o.route == "settings?section=link-cloud"),
        "cmd.link.retry 的出路要落到云端组锚点"
    );
    // 重看引导：向导窗口，落点 wizard/replay（票 07）；虚拟麦横幅另有 wizard/vmic。
    let w = r.run("cmd.window.wizard");
    assert!(
        w.ok && w
            .open
            .as_ref()
            .is_some_and(|o| o.window == "wizard" && o.route == "wizard/replay")
    );
    // B364②：缺权限/缺模型/虚拟麦横幅的出路各有自己的落点。
    for (id, window, route) in [
        ("cmd.window.permissions", "wizard", "wizard/permissions"),
        (
            "cmd.window.vmic",
            "main",
            "settings/sub/mic-guide?focus=vmic",
        ),
        ("cmd.window.models", "main", "settings/models"),
    ] {
        let x = r.run(id);
        assert!(
            x.ok && x
                .open
                .as_ref()
                .is_some_and(|o| o.window == window && o.route == route),
            "{id}"
        );
    }
    // 未知 id 不 panic，给白话
    let u = r.run("cmd.nope");
    assert!(!u.ok && u.toast.is_some());
    // 没有宿主时字幕开关也有出路
    let svc = Services::in_memory();
    let bare = AppState::with_services(svc);
    assert!(!bare.quick_run("cmd.overlay.toggle", None).result.ok);
}

#[test]
fn quick_run_mru_tracks_phrases_and_scenes_not_commands() {
    let r = rig();
    r.run("cmd.lang.swap");
    r.run("scene.builtin.careful");
    let m = r.state.services().quick.mru();
    assert_eq!(m.entries().len(), 1);
    assert_eq!(m.entries()[0].id, "scene.builtin.careful");
}
