//! 浮层单测公共夹具；按主题分到同目录各文件。

use super::*;

fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect { x, y, w, h }
}
fn mons() -> Vec<Monitor> {
    vec![
        Monitor {
            id: "A".into(),
            frame: r(0.0, 0.0, 1920.0, 1080.0),
            primary: true,
        },
        Monitor {
            id: "B".into(),
            frame: r(1920.0, 0.0, 1280.0, 800.0),
            primary: false,
        },
    ]
}
// ---- T-0041 ----

use crate::platform::OverlayPanel;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct MockPanel {
    calls: Mutex<Vec<String>>,
}
impl MockPanel {
    fn log(&self) -> Vec<String> {
        self.calls.lock().map(|g| g.clone()).unwrap_or_default()
    }
    fn push(&self, s: String) {
        if let Ok(mut g) = self.calls.lock() {
            g.push(s);
        }
    }
}
impl OverlayPanel for MockPanel {
    fn show(&self) {
        self.push("show".into());
    }
    fn hide(&self) {
        self.push("hide".into());
    }
    fn set_level(&self, level: OverlayLevel) {
        self.push(format!("level:{}", level.raw_level()));
    }
    fn restore_position(&self, _pos: &SavedPosition) {
        self.push("restore".into());
    }
    fn move_to(&self, x: f64, y: f64) {
        self.push(format!("move:{x},{y}"));
    }
    fn set_space_behavior(&self, b: &SpaceBehavior) {
        self.push(format!("space:{}", b.join_all_spaces));
    }
}

mod placement;
mod policy_follow;
mod position;
