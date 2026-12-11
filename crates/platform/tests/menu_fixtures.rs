//! 慢测试：读取 tests/fixtures 真实文件，校验 MenuModel 的 JSON 形状与契约样例一致。

use ptt_platform::{MenuItem, MenuModel};

#[test]
fn mock_menu_json_shape_matches_contract_fixtures() {
    // 契约样例（spec/ipc.md「MenuModel 的 JSON 形状」）：kind 为内联标签，可选 checked/children。
    let dir =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/quick");
    for name in ["menu_model.full.json", "menu_model.minimal.json"] {
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let m: MenuModel = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(serde_json::to_value(&m).unwrap(), v, "{name} 往返不一致");
    }
    let v = serde_json::to_value(MenuItem::check("a", "b", true)).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"id":"a","label":"b","enabled":true,"kind":"check","checked":true})
    );
}
