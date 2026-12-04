//! 快捷操作：U6b 入口接线（发言模式 N-070）。

use super::*;

#[test]
fn quick_run_speak_mode_ids_write_config_and_tray_state_follows() {
    let r = rig();
    assert_eq!(
        r.state.tray_state().speak_mode,
        "off",
        "全新安装默认不翻译（G01）"
    );
    let run = r.run_full("cmd.speak_mode.hold");
    assert!(run.result.ok);
    assert_eq!(r.cfg().get_str("speak.mode"), Some("hold"));
    let run = r.run_full("cmd.speak_mode.auto");
    assert!(run.result.ok);
    assert!(run.result.toast.unwrap().text.contains("一直说")); // 票 11：三态统一叫「发言方式：一直说」
    assert_eq!(r.cfg().get_str("speak.mode"), Some("auto"));
    assert_eq!(
        r.state.tray_state().speak_mode,
        "auto",
        "托盘/字幕条共用的快照同步"
    );
    // 切回 A；已是该模式再点一次不出错
    let run = r.run_full("cmd.speak_mode.hold");
    assert!(run.result.toast.unwrap().text.contains("按住说话")); // 票 11：三态统一叫「发言方式：按住说话」
    assert_eq!(r.cfg().get_str("speak.mode"), Some("hold"));
    assert!(r.run("cmd.speak_mode.hold").ok);
    // 切到不翻译：写 `speak.mode=off`，托盘快照与 toast 跟随；已是该模式再点不出错
    let run = r.run_full("cmd.speak_mode.off");
    assert!(run.result.ok);
    // D4（票 06/11）：三态逐字为「不说话 / 按住说话 / 一直说」，不再叫「关闭」。
    assert!(run.result.toast.unwrap().text.contains("不说话"));
    assert_eq!(r.cfg().get_str("speak.mode"), Some("off"));
    assert_eq!(r.state.tray_state().speak_mode, "off");
    assert!(r.run("cmd.speak_mode.off").ok);
}
