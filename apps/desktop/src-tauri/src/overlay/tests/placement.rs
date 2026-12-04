//! 浮层：显示器选择、默认位置与位置记忆。

use super::*;

#[test]
fn pick_monitor_fixed_cursor_meeting() {
    let m = mons();
    let saved = SavedPosition {
        monitor_id: "B".into(),
        rel_x: 0.0,
        rel_y: 0.0,
    };
    let id = |x: Option<&Monitor>| x.map(|m| m.id.clone());
    // Fixed：记忆屏；记忆屏不存在 → 主屏；无记忆 → 主屏
    assert_eq!(
        id(pick_monitor(
            ScreenFollow::Fixed,
            Some(&saved),
            None,
            None,
            &m
        )),
        Some("B".into())
    );
    let gone = SavedPosition {
        monitor_id: "Z".into(),
        ..saved.clone()
    };
    assert_eq!(
        id(pick_monitor(
            ScreenFollow::Fixed,
            Some(&gone),
            None,
            None,
            &m
        )),
        Some("A".into())
    );
    assert_eq!(
        id(pick_monitor(ScreenFollow::Fixed, None, None, None, &m)),
        Some("A".into())
    );
    // 跟随鼠标
    assert_eq!(
        id(pick_monitor(
            ScreenFollow::FollowCursor,
            None,
            Some((2500.0, 100.0)),
            None,
            &m
        )),
        Some("B".into())
    );
    // 鼠标在所有屏之外/NaN/缺失：回落 Fixed 结果
    assert_eq!(
        id(pick_monitor(
            ScreenFollow::FollowCursor,
            Some(&saved),
            Some((-9000.0, 0.0)),
            None,
            &m
        )),
        Some("B".into())
    );
    assert_eq!(
        id(pick_monitor(
            ScreenFollow::FollowCursor,
            None,
            Some((f64::NAN, 0.0)),
            None,
            &m
        )),
        Some("A".into())
    );
    // 跟随会议窗口：按窗口中心
    assert_eq!(
        id(pick_monitor(
            ScreenFollow::FollowMeeting,
            None,
            None,
            Some(r(1800.0, 0.0, 400.0, 300.0)),
            &m
        )),
        Some("B".into()) // 中心 x=2000 落在 B
    );
    assert_eq!(
        id(pick_monitor(
            ScreenFollow::FollowMeeting,
            None,
            None,
            Some(r(f64::NAN, 0.0, 1.0, 1.0)),
            &m
        )),
        Some("A".into())
    );
    assert!(pick_monitor(ScreenFollow::Fixed, None, None, None, &[]).is_none());
}

#[test]
fn default_position_is_bottom_center_and_clamped() {
    let m = &mons()[0];
    assert_eq!(
        default_position((720.0, 140.0), m),
        (600.0, 1080.0 - 140.0 - BOTTOM_MARGIN)
    );
    // 窗口比屏幕大：贴左上
    assert_eq!(default_position((5000.0, 5000.0), m), (0.0, 0.0));
    // 非法尺寸按 0
    assert_eq!(
        default_position((f64::NAN, f64::NAN), m),
        (960.0, 1080.0 - BOTTOM_MARGIN)
    );
    // 副屏偏移
    let b = &mons()[1];
    assert_eq!(
        default_position((400.0, 100.0), b),
        (1920.0 + 440.0, 800.0 - 100.0 - BOTTOM_MARGIN)
    );
}

#[test]
fn fit_size_to_monitor_keeps_user_size_inside_screen_and_minimum() {
    let m = &mons()[0]; // 1920×1080
    let min = (360.0, 80.0);
    // 正常尺寸原样保留
    assert_eq!(fit_size_to_monitor((600.0, 180.0), min, m), (600.0, 180.0));
    // 小于最小尺寸 → 抬到最小
    assert_eq!(fit_size_to_monitor((10.0, 10.0), min, m), min);
    // 宽超过可用宽 90% → 压到 1728；高超过屏高 → 压到 1080
    assert_eq!(
        fit_size_to_monitor((5000.0, 5000.0), min, m),
        (1728.0, 1080.0)
    );
    // 非有限值按最小尺寸
    assert_eq!(fit_size_to_monitor((f64::NAN, f64::INFINITY), min, m), min);
    // 小屏（1280×800）上把窗口压到屏内
    assert_eq!(
        fit_size_to_monitor((2000.0, 900.0), min, &mons()[1]),
        (1152.0, 800.0)
    );
    // 屏比最小尺寸还小：保留最小尺寸（窗口完整可见由系统夹紧兜底）
    let tiny = Monitor {
        id: "T".into(),
        frame: r(0.0, 0.0, 300.0, 60.0),
        primary: true,
    };
    assert_eq!(fit_size_to_monitor((500.0, 500.0), min, &tiny), min);
}

#[test]
fn size_for_config_converts_physical_pixels_and_clamps() {
    let min = (360.0, 80.0);
    // 1x：原样取整
    assert_eq!(size_for_config((600, 180), 1.0, min, 4000.0), (600, 180));
    // 2x：物理 → 逻辑（再取整）
    assert_eq!(size_for_config((1201, 361), 2.0, min, 4000.0), (601, 181));
    // 小于最小 / 大于最大
    assert_eq!(size_for_config((10, 10), 1.0, min, 4000.0), (360, 80));
    assert_eq!(
        size_for_config((9000, 9000), 1.0, min, 4000.0),
        (4000, 4000)
    );
    // 非法缩放按 1 处理
    assert_eq!(
        size_for_config((600, 180), f64::NAN, min, 4000.0),
        (600, 180)
    );
    assert_eq!(size_for_config((600, 180), 0.0, min, 4000.0), (600, 180));
}

#[test]
fn resolve_placement_cases() {
    let m = mons();
    let on_b = SavedPosition {
        monitor_id: "B".into(),
        rel_x: 80.0,
        rel_y: 100.0,
    };
    let p = resolve_placement(Some(&on_b), (400.0, 100.0), &m).unwrap();
    assert_eq!(
        (p.monitor_id.as_str(), p.x, p.y, p.fell_back),
        ("B", 2000.0, 100.0, false)
    );
    // 外接屏被拔：回落主屏底部居中
    let only_a = vec![m[0].clone()];
    let p = resolve_placement(Some(&on_b), (720.0, 140.0), &only_a).unwrap();
    assert_eq!(p.monitor_id, "A");
    assert!(p.fell_back);
    assert_eq!((p.x, p.y), (600.0, 1080.0 - 140.0 - BOTTOM_MARGIN));
    // 无记忆：主屏底部居中，不算回落
    let p = resolve_placement(None, (720.0, 140.0), &m).unwrap();
    assert!(!p.fell_back);
    assert_eq!(p.monitor_id, "A");
    assert!(resolve_placement(None, (1.0, 1.0), &[]).is_none());
}

#[test]
fn position_memory_notifies_once_and_keeps_saved_for_return() {
    let m = mons();
    let only_a = vec![m[0].clone()];
    let mut mem = PositionMemory::new(None);
    mem.user_moved(r(2000.0, 100.0, 400.0, 100.0), &m);
    assert_eq!(mem.saved().map(|s| s.monitor_id.as_str()), Some("B"));

    // 外接屏消失：回落并提示一次
    let r1 = mem.resolve((400.0, 100.0), &only_a).unwrap();
    assert!(r1.placement.fell_back && r1.notify_moved_to_main);
    let r2 = mem.resolve((400.0, 100.0), &only_a).unwrap();
    assert!(r2.placement.fell_back && !r2.notify_moved_to_main);
    // 记忆没被回落覆盖；屏回来后回到原位，并重置提示
    assert_eq!(mem.saved().map(|s| s.monitor_id.as_str()), Some("B"));
    let r3 = mem.resolve((400.0, 100.0), &m).unwrap();
    assert!(!r3.placement.fell_back);
    assert_eq!((r3.placement.x, r3.placement.y), (2000.0, 100.0));
    let r4 = mem.resolve((400.0, 100.0), &only_a).unwrap();
    assert!(r4.notify_moved_to_main);

    // 重置位置：无记忆
    mem.reset();
    assert!(mem.saved().is_none());
    // 非法几何不更新记忆
    mem.user_moved(r(f64::NAN, 0.0, 1.0, 1.0), &m);
    assert!(mem.saved().is_none());
}

#[test]
fn follow_gate_debounces_flapping() {
    let mut g = FollowGate::new(3);
    g.set_current("A");
    assert_eq!(g.current(), Some("A"));
    // 抖动：B,A,B,A 不切换
    for t in ["B", "A", "B", "A", "B", "A"] {
        assert_eq!(g.observe(t), None);
    }
    // 连续 3 次 B → 切换一次
    assert_eq!(g.observe("B"), None);
    assert_eq!(g.observe("B"), None);
    assert_eq!(g.observe("B"), Some("B".to_string()));
    assert_eq!(g.current(), Some("B"));
    assert_eq!(g.observe("B"), None);
    // required=0 按 1 处理
    let mut one = FollowGate::new(0);
    assert_eq!(one.observe("X"), Some("X".to_string()));
}
