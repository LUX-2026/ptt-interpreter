//! 会议检测探针（U8 15c，spec/platform-abstraction + spec/ipc/12）：只读、最小信息。
//!
//! 只回答两件事：①哪些已知会议软件的进程在运行（按 bundle id 匹配，**不读窗口标题/内容、不读摄像头、不读静音状态**）；
//! ②默认麦克风是否正被某个进程使用（含本进程，调用方负责排除自占用）。读不到一律返回 `None`，不当“没有”。
//! 蓝牙耳机的麦克风常读不到占用状态，必漏判，文案须告知（backlog N-107）。

use serde::{Deserialize, Serialize};

/// 已知会议软件（规范名）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingApp {
    Zoom,
    Teams,
    Feishu,
    TencentMeeting,
    Webex,
}

impl MeetingApp {
    pub fn as_str(self) -> &'static str {
        match self {
            MeetingApp::Zoom => "zoom",
            MeetingApp::Teams => "teams",
            MeetingApp::Feishu => "feishu",
            MeetingApp::TencentMeeting => "tencent_meeting",
            MeetingApp::Webex => "webex",
        }
    }
}

/// bundle id → 会议软件。清单取自各软件公开的 bundle id，**需真机核对**（飞书/腾讯会议易变，见分册 27）。
pub const KNOWN_BUNDLES: &[(&str, MeetingApp)] = &[
    ("us.zoom.xos", MeetingApp::Zoom),
    ("com.microsoft.teams", MeetingApp::Teams),
    ("com.microsoft.teams2", MeetingApp::Teams),
    ("com.electron.lark", MeetingApp::Feishu),
    ("com.bytedance.lark", MeetingApp::Feishu),
    ("com.electron.lark.iron", MeetingApp::Feishu),
    ("com.tencent.meeting", MeetingApp::TencentMeeting),
    ("com.tencent.wemeet", MeetingApp::TencentMeeting),
    ("com.cisco.webexmeetingsapp", MeetingApp::Webex),
    ("cisco-systems.spark", MeetingApp::Webex),
];

pub fn classify_bundle(bundle_id: &str) -> Option<MeetingApp> {
    KNOWN_BUNDLES
        .iter()
        .find(|(b, _)| b.eq_ignore_ascii_case(bundle_id))
        .map(|(_, a)| *a)
}

pub trait MeetingProbe: Send + Sync {
    /// 正在运行的已知会议软件（去重）；读不到进程列表返回 `None`。
    fn running_meeting_apps(&self) -> Option<Vec<MeetingApp>>;
    /// 默认输入设备正被某进程使用（`kAudioDevicePropertyDeviceIsRunningSomewhere`，含本进程）；读不到 `None`。
    fn default_input_in_use(&self) -> Option<bool>;
}

/// 不支持的平台：什么都读不到。
#[derive(Debug, Default)]
pub struct UnsupportedMeetingProbe;

impl MeetingProbe for UnsupportedMeetingProbe {
    fn running_meeting_apps(&self) -> Option<Vec<MeetingApp>> {
        None
    }
    fn default_input_in_use(&self) -> Option<bool> {
        None
    }
}

/// 可设定读数的探针（测试与 mock 平台用）。
#[derive(Debug, Default)]
pub struct StaticMeetingProbe {
    pub state: std::sync::Mutex<(Option<Vec<MeetingApp>>, Option<bool>)>,
    pub calls: std::sync::atomic::AtomicU32,
}

impl StaticMeetingProbe {
    pub fn set(&self, apps: Option<Vec<MeetingApp>>, in_use: Option<bool>) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = (apps, in_use);
    }
}

impl MeetingProbe for StaticMeetingProbe {
    fn running_meeting_apps(&self) -> Option<Vec<MeetingApp>> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .clone()
    }
    fn default_input_in_use(&self) -> Option<bool> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.state.lock().unwrap_or_else(|e| e.into_inner()).1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_bundles_map_and_unknown_do_not() {
        assert_eq!(classify_bundle("us.zoom.xos"), Some(MeetingApp::Zoom));
        assert_eq!(classify_bundle("US.ZOOM.XOS"), Some(MeetingApp::Zoom));
        assert_eq!(
            classify_bundle("com.microsoft.teams2"),
            Some(MeetingApp::Teams)
        );
        assert_eq!(
            classify_bundle("com.tencent.meeting"),
            Some(MeetingApp::TencentMeeting)
        );
        assert_eq!(classify_bundle("com.apple.Safari"), None);
        assert_eq!(classify_bundle(""), None);
    }

    #[test]
    fn unsupported_reads_nothing() {
        let p = UnsupportedMeetingProbe;
        assert_eq!(p.running_meeting_apps(), None);
        assert_eq!(p.default_input_in_use(), None);
    }
}
