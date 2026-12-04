//! 浮层：位置保存/还原/多屏。

use super::*;

#[test]
fn save_assigns_monitor_by_center() {
    let s = save_position(r(2000.0, 100.0, 400.0, 100.0), &mons()).unwrap();
    assert_eq!(
        s,
        SavedPosition {
            monitor_id: "B".into(),
            rel_x: 80.0,
            rel_y: 100.0
        }
    );
    let off = save_position(r(9000.0, 9000.0, 10.0, 10.0), &mons()).unwrap();
    assert_eq!(off.monitor_id, "A");
    assert!(save_position(r(0.0, 0.0, 1.0, 1.0), &[]).is_none());
}

#[test]
fn restore_on_same_monitor() {
    let s = SavedPosition {
        monitor_id: "B".into(),
        rel_x: 80.0,
        rel_y: 100.0,
    };
    assert_eq!(
        restore_position(&s, (400.0, 100.0), &mons()),
        Some((2000.0, 100.0))
    );
}

#[test]
fn restore_falls_back_to_primary_and_clamps() {
    let s = SavedPosition {
        monitor_id: "GONE".into(),
        rel_x: 1500.0,
        rel_y: 900.0,
    };
    // 主屏 1920x1080，窗口 720x140：x 夹到 1200，y 900 已可见
    assert_eq!(
        restore_position(&s, (720.0, 140.0), &mons()),
        Some((1200.0, 900.0))
    );
    let neg = SavedPosition {
        monitor_id: "GONE".into(),
        rel_x: -50.0,
        rel_y: -5.0,
    };
    assert_eq!(
        restore_position(&neg, (720.0, 140.0), &mons()),
        Some((0.0, 0.0))
    );
}

#[test]
fn restore_clamps_when_monitor_shrank_and_oversize_window() {
    let s = SavedPosition {
        monitor_id: "B".into(),
        rel_x: 1000.0,
        rel_y: 0.0,
    };
    assert_eq!(
        restore_position(&s, (720.0, 140.0), &mons()),
        Some((2480.0, 0.0))
    );
    assert_eq!(
        restore_position(&s, (5000.0, 5000.0), &mons()),
        Some((1920.0, 0.0))
    );
    assert!(restore_position(&s, (1.0, 1.0), &[]).is_none());
}

#[test]
fn restore_without_primary_uses_first() {
    let mut m = mons();
    m[0].primary = false;
    let s = SavedPosition {
        monitor_id: "X".into(),
        rel_x: 0.0,
        rel_y: 0.0,
    };
    assert_eq!(restore_position(&s, (10.0, 10.0), &m), Some((0.0, 0.0)));
}

/// bl-06：坐标全由自身纯函数按“可用区”（平台给的 Monitor.frame）计算，覆盖主屏（菜单栏占用后
/// 可用区 y 偏移且高度变小）、副屏在左侧（全局 x 为负）与菜单栏隐藏后可用区铺满三种输入。
#[test]
fn work_area_coordinates_cover_menu_bar_and_left_secondary() {
    // 主屏：菜单栏占 25 逻辑像素（frame 已是可用区）；副屏在左侧，全局坐标为负。
    let multi = [
        Monitor {
            id: "main".into(),
            frame: Rect {
                x: 0.0,
                y: 25.0,
                w: 1920.0,
                h: 1030.0,
            },
            primary: true,
        },
        Monitor {
            id: "left".into(),
            frame: Rect {
                x: -1280.0,
                y: 25.0,
                w: 1280.0,
                h: 720.0,
            },
            primary: false,
        },
    ];
    // 主屏默认底部居中：完全落在可用区内（不压菜单栏，也不越过 Dock 预留的底部边距）。
    assert_eq!(default_position((720.0, 140.0), &multi[0]), (600.0, 867.0));
    // 副屏在左侧：恢复相对坐标按该屏 frame 换算，x 为负。
    let saved = SavedPosition {
        monitor_id: "left".into(),
        rel_x: 10.0,
        rel_y: 20.0,
    };
    assert_eq!(
        restore_position(&saved, (400.0, 100.0), &multi),
        Some((-1270.0, 45.0))
    );
    // 窗口中心落在副屏 → 保存值归属副屏。
    let on_left = save_position(r(-1200.0, 100.0, 400.0, 100.0), &multi).unwrap();
    assert_eq!(on_left.monitor_id, "left");
    assert_eq!((on_left.rel_x, on_left.rel_y), (80.0, 75.0));
    // 菜单栏隐藏：可用区从 y=0 铺满整屏，同一相对坐标不需要任何特判。
    let full = [Monitor {
        id: "main".into(),
        frame: Rect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        },
        primary: true,
    }];
    assert_eq!(default_position((720.0, 140.0), &full[0]), (600.0, 892.0));
    assert_eq!(
        restore_position(&saved, (400.0, 100.0), &full),
        Some((10.0, 20.0))
    );
}

#[test]
fn saved_size_prefers_this_screen_then_global() {
    // 票 07 验收 P1-5：内置屏 B 记住 1000×300，外接屏 A 记住 800×260，各自一套。
    let sizes = serde_json::json!({
        "BuiltIn": { "w": 1000, "h": 300 },
        "External": { "w": 800, "h": 260 }
    });
    let global = Some((720.0, 240.0));
    assert_eq!(
        saved_size_for_screen(Some(&sizes), Some("BuiltIn"), global),
        Some((1000.0, 300.0))
    );
    assert_eq!(
        saved_size_for_screen(Some(&sizes), Some("External"), global),
        Some((800.0, 260.0))
    );
    // 没见过的屏 / 没有记忆 → 全局
    assert_eq!(
        saved_size_for_screen(Some(&sizes), Some("NewScreen"), global),
        Some((720.0, 240.0))
    );
    assert_eq!(saved_size_for_screen(Some(&sizes), None, global), global);
    // 条目非法（缺 h / 非正数）→ 全局；全局也没有 → None（用规格默认）
    let bad = serde_json::json!({ "Bad": { "w": 900 }, "Zero": { "w": 0, "h": 10 } });
    assert_eq!(
        saved_size_for_screen(Some(&bad), Some("Bad"), global),
        global
    );
    assert_eq!(
        saved_size_for_screen(Some(&bad), Some("Zero"), global),
        global
    );
    assert_eq!(saved_size_for_screen(Some(&bad), Some("Bad"), None), None);
}
