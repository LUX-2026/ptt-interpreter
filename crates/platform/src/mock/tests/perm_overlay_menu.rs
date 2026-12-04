//! 平台 mock 测试：权限/浮层/托盘/菜单。

use super::*;

#[tokio::test]
async fn permission_state_transitions() {
    let (s, h) = build();
    let mut ev = s.perms.events();
    assert_eq!(
        s.perms.state(PermKind::Microphone),
        PermState::NotDetermined
    );
    assert_eq!(
        s.perms.state(PermKind::Accessibility),
        PermState::NotApplicable
    );
    assert_eq!(
        s.perms.request(PermKind::Microphone).unwrap(),
        PermState::Granted
    );
    assert_eq!(
        ev.recv().await.unwrap(),
        PermEvent::Changed(PermKind::Microphone, PermState::Granted)
    );
    h.perms.revoke(PermKind::Microphone);
    assert_eq!(s.perms.state(PermKind::Microphone), PermState::Denied);
    assert_eq!(
        s.perms.request(PermKind::Microphone).unwrap(),
        PermState::Denied
    );
    h.perms.set_request_result(PermState::NeedsSystemSettings);
    assert_eq!(
        s.perms.request(PermKind::SystemAudio).unwrap(),
        PermState::NeedsSystemSettings
    );
    s.perms.open_settings(PermKind::SystemAudio).unwrap();
    assert_eq!(h.perms.settings_opened(), vec![PermKind::SystemAudio]);
}

#[test]
fn overlay_requires_create_and_records_state() {
    let (s, h) = build();
    assert!(s.overlay.set_visible(true).is_err());
    assert!(s.overlay.probe_fullscreen().is_err());
    s.overlay.create(OverlayStyle::Overlay).unwrap();
    s.overlay.set_style(OverlayStyle::Bar).unwrap();
    s.overlay.set_visible(true).unwrap();
    assert_eq!(
        h.overlay.snapshot(),
        OverlaySnapshot {
            created: true,
            style: Some(OverlayStyle::Bar),
            visible: true
        }
    );
    assert!(s.overlay.probe_fullscreen().unwrap().covers_fullscreen);
    h.overlay.set_probe_fails(true);
    assert!(!s.overlay.probe_fullscreen().unwrap().covers_fullscreen);
}

#[tokio::test]
async fn tray_state_menu_and_click() {
    let (s, h) = build();
    let mut ev = s.tray.events();
    assert_eq!(h.tray.current_state(), None);
    s.tray.set_state(TrayState::Recording).unwrap();
    s.tray
        .set_menu(MenuModel {
            items: vec![MenuItem::item("quit", "Quit")],
        })
        .unwrap();
    assert_eq!(h.tray.current_state(), Some(TrayState::Recording));
    assert_eq!(h.tray.current_menu().items.len(), 1);
    h.tray.click("quit");
    assert_eq!(ev.recv().await.unwrap(), TrayEvent::MenuItem("quit".into()));
}

fn sample_menu() -> MenuModel {
    MenuModel {
        items: vec![
            MenuItem::info("status", "○ 未开始"),
            MenuItem::separator(),
            MenuItem::submenu(
                "scenes",
                "场景",
                vec![
                    MenuItem::check("scene.a", "线上大会", true),
                    MenuItem::submenu(
                        "scenes.builtin",
                        "内置预设",
                        vec![MenuItem::check("scene.builtin.fast", "快速发言", false)],
                    ),
                ],
            ),
            MenuItem::item("quit", "退出"),
        ],
    }
}

#[test]
fn mock_menu_nested_model_is_stored_and_queryable() {
    let (s, h) = build();
    s.tray.set_menu(sample_menu()).unwrap();
    let m = h.tray.current_menu();
    assert_eq!(m, sample_menu());
    assert_eq!(m.max_depth(), 3);
    assert_eq!(
        m.find("scene.a").map(|i| i.kind.clone()),
        Some(MenuKind::Check { checked: true })
    );
    assert!(!m.find("status").unwrap().enabled);
    // 分隔线不参与按 id 查找
    assert!(m.find(MENU_SEPARATOR_ID).is_none());
}

#[test]
fn mock_menu_text_snapshot_marks_check_submenu_disabled_and_separator() {
    let t = sample_menu().to_text();
    assert_eq!(
        t,
        "○ 未开始  (灰)\n---\n场景 ▸\n    [x] 线上大会\n    内置预设 ▸\n        [ ] 快速发言\n退出\n"
    );
}

#[test]
fn mock_menu_hash_changes_only_when_content_changes() {
    use std::hash::{Hash, Hasher};
    let h = |m: &MenuModel| {
        let mut s = std::collections::hash_map::DefaultHasher::new();
        m.hash(&mut s);
        s.finish()
    };
    let a = sample_menu();
    let mut b = sample_menu();
    assert_eq!(h(&a), h(&b));
    b.items[3].label = "退出同传箱".into();
    assert_ne!(h(&a), h(&b));
}
