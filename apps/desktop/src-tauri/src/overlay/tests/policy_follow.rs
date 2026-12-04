//! 浮层：Space 行为、可见性策略、控制器与跟随。

use super::*;

#[test]
fn space_behavior_overlay_flags() {
    let b = SpaceBehavior::OVERLAY;
    assert!(b.join_all_spaces && b.full_screen_auxiliary);
    assert!(b.stationary && b.ignores_cycle);
    assert!(!b.hides_on_deactivate && !b.can_become_key);
}

#[test]
fn visibility_policy_user_and_sharing() {
    let mut p = VisibilityPolicy::new(true, false);
    assert!(p.decide().visible);
    // 共享开始 → 自动隐藏
    p.set_sharing(true);
    let d = p.decide();
    assert_eq!(
        (d.visible, d.reason),
        (false, Some(HideReason::ScreenSharing))
    );
    assert_eq!(d.menu_label(), "显示浮层（共享屏幕时已隐藏）");
    // 共享结束 → 自动恢复
    p.set_sharing(false);
    assert!(p.decide().visible);
    assert_eq!(p.decide().menu_label(), "隐藏浮层");
}

#[test]
fn visibility_policy_toggle_and_override() {
    let mut p = VisibilityPolicy::new(true, false);
    // 手动隐藏优先于一切；共享结束后仍保持手动隐藏
    assert!(!p.toggle().visible);
    p.set_sharing(true);
    p.set_sharing(false);
    assert_eq!(p.decide().reason, Some(HideReason::UserHidden));
    assert!(p.toggle().visible);
    // 共享中被自动隐藏，用户点“显示”：本次共享内保持显示，共享结束后重置
    p.set_sharing(true);
    assert!(!p.decide().visible);
    assert!(p.toggle().visible);
    assert!(p.decide().visible);
    p.set_sharing(false);
    p.set_sharing(true);
    assert!(!p.decide().visible);
}

#[test]
fn visibility_policy_options() {
    // 选项关闭：共享不影响
    let mut off = VisibilityPolicy::new(false, false);
    off.set_sharing(true);
    assert!(off.decide().visible);
    // 平台本就不进共享画面：无需隐藏
    let mut cap = VisibilityPolicy::new(true, true);
    cap.set_sharing(true);
    assert!(cap.decide().visible);
    cap.set_hidden_from_capture(false);
    assert!(!cap.decide().visible);
    cap.set_hide_when_sharing(false);
    assert!(cap.decide().visible);
}

#[test]
fn controller_applies_panel_calls_only_on_change() {
    let panel = Arc::new(MockPanel::default());
    let mut c = OverlayController::new(panel.clone(), VisibilityPolicy::new(true, false));
    c.init_panel(OverlayLevel::Status);
    assert_eq!(
        panel.log(),
        vec!["level:25".to_string(), "space:true".to_string()]
    );
    assert!(c.apply().visible);
    c.apply(); // 无变化不重复调用
    assert!(!c.set_sharing(true).visible);
    c.set_sharing(true);
    assert!(c.set_sharing(false).visible);
    assert!(!c.toggle().visible);
    assert!(c.toggle().visible);
    let log = panel.log();
    assert_eq!(
        &log[2..],
        ["show", "hide", "show", "hide", "show"].map(String::from)
    );
    assert!(c.set_hide_when_sharing(false).visible);
}

#[test]
fn controller_places_window_via_panel() {
    let panel = Arc::new(MockPanel::default());
    let c = OverlayController::new(panel.clone(), VisibilityPolicy::default());
    let m = mons();
    let mut mem = PositionMemory::new(Some(SavedPosition {
        monitor_id: "B".into(),
        rel_x: 80.0,
        rel_y: 100.0,
    }));
    let res = c.place(&mut mem, (400.0, 100.0), &m).unwrap();
    assert!(!res.notify_moved_to_main);
    // 外接屏拔掉：移到主屏底部居中并提示
    let res = c.place(&mut mem, (400.0, 100.0), &m[..1]).unwrap();
    assert!(res.notify_moved_to_main);
    assert_eq!(
        panel.log(),
        vec![
            "move:2000,100".to_string(),
            format!("move:760,{}", 1080.0 - 100.0 - BOTTOM_MARGIN)
        ]
    );
    assert!(c.place(&mut mem, (1.0, 1.0), &[]).is_none());
}

#[test]
fn follow_cursor_switches_monitor_only_after_consecutive_observations() {
    let panel = Arc::new(MockPanel::default());
    let mut c = OverlayController::new(panel.clone(), VisibilityPolicy::default());
    let m = mons();
    let mut mem = PositionMemory::new(None);
    let size = (400.0, 100.0);
    // 首次定位：记忆为空 → 主屏 A 底部居中，并把 A 记为当前屏
    let first = c
        .place_following(
            &mut mem,
            size,
            &m,
            ScreenFollow::FollowCursor,
            Some((2000.0, 50.0)),
            None,
        )
        .unwrap();
    assert_eq!(first.placement.monitor_id, "A");
    let moves_after_first = panel.log().len();
    // 鼠标在 B 屏：前两次观测不换屏，第三次才换
    for _ in 0..2 {
        assert!(c
            .place_following(
                &mut mem,
                size,
                &m,
                ScreenFollow::FollowCursor,
                Some((2000.0, 50.0)),
                None
            )
            .is_none());
    }
    assert_eq!(panel.log().len(), moves_after_first, "去抖期间不得移动窗口");
    let r = c
        .place_following(
            &mut mem,
            size,
            &m,
            ScreenFollow::FollowCursor,
            Some((2000.0, 50.0)),
            None,
        )
        .unwrap();
    assert_eq!(r.placement.monitor_id, "B");
    assert!(!r.notify_moved_to_main);
    // B 屏 1920..3200 x 0..800：底部居中
    assert_eq!(
        panel.log().last().cloned(),
        Some(format!("move:2360,{}", 800.0 - 100.0 - BOTTOM_MARGIN))
    );
    // 位置记忆不被跟随改写
    assert!(mem.saved().is_none());
    // 鼠标回到 B 屏内抖动（观测仍是 B）不再移动
    assert!(c
        .place_following(
            &mut mem,
            size,
            &m,
            ScreenFollow::FollowCursor,
            Some((2100.0, 60.0)),
            None
        )
        .is_none());
}

#[test]
fn follow_meeting_uses_meeting_window_center_and_falls_back_without_it() {
    let panel = Arc::new(MockPanel::default());
    let mut c = OverlayController::new(panel.clone(), VisibilityPolicy::default());
    let m = mons();
    let mut mem = PositionMemory::new(None);
    let size = (400.0, 100.0);
    c.place_following(&mut mem, size, &m, ScreenFollow::FollowMeeting, None, None)
        .unwrap();
    let meeting = Some(r(2000.0, 100.0, 800.0, 500.0));
    let mut moved = None;
    for _ in 0..3 {
        moved = c.place_following(
            &mut mem,
            size,
            &m,
            ScreenFollow::FollowMeeting,
            None,
            meeting,
        );
    }
    assert_eq!(moved.unwrap().placement.monitor_id, "B");
    // 拿不到会议窗位置：回落记忆（无记忆=主屏），连续 3 次后回到 A
    let mut back = None;
    for _ in 0..3 {
        back = c.place_following(&mut mem, size, &m, ScreenFollow::FollowMeeting, None, None);
    }
    assert_eq!(back.unwrap().placement.monitor_id, "A");
}

#[test]
fn fixed_mode_behaves_like_place_and_resets_follow_baseline() {
    let panel = Arc::new(MockPanel::default());
    let mut c = OverlayController::new(panel.clone(), VisibilityPolicy::default());
    let m = mons();
    let mut mem = PositionMemory::new(Some(SavedPosition {
        monitor_id: "B".into(),
        rel_x: 80.0,
        rel_y: 100.0,
    }));
    let size = (400.0, 100.0);
    // 固定模式即使鼠标在 A 屏也按记忆放在 B
    let r = c
        .place_following(
            &mut mem,
            size,
            &m,
            ScreenFollow::Fixed,
            Some((10.0, 10.0)),
            None,
        )
        .unwrap();
    assert_eq!(
        (r.placement.monitor_id.as_str(), r.placement.x),
        ("B", 2000.0)
    );
    // 跟随到 A 需连续 3 次
    let mut last = None;
    for _ in 0..3 {
        last = c.place_following(
            &mut mem,
            size,
            &m,
            ScreenFollow::FollowCursor,
            Some((10.0, 10.0)),
            None,
        );
    }
    assert_eq!(last.unwrap().placement.monitor_id, "A");
}
