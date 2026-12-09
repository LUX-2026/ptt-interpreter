//! 窗口位置/尺寸记忆与缺屏回落（V2-1A，07 §G16；字幕窗 `overlay.rs` 与主窗口共用）。
//!
//! 纯逻辑，无 Tauri、无 `cfg(target_os)`：
//! - [`FrameRecord`]：`ui.window_frame.<main|settings>` 的落盘形态 `{monitor_id, rel_x, rel_y, w, h}`
//!   （位置 = 相对所属显示器左上角的逻辑像素；尺寸 = 逻辑像素；与 `subtitle.pos` 同口径，多屏缩放比不同也稳）；
//! - [`resolve_frame`]：记忆 → 实际位置/尺寸。**屏在** → 按相对坐标恢复并夹紧到该屏内；**屏不在** → 回落主屏居中，
//!   `fell_back=true`；**没有记忆** → `None`（调用方用系统默认摆位）。回落**从不**覆盖记忆（外接屏回来后自动回去）；
//! - [`MissingNotice`]：同一块缺失的屏"只提示一次"，该屏回来（或用户重新摆放/重置）后重新计。

use ptt_core::Config;
use serde::{Deserialize, Serialize};

use crate::overlay::{restore_position, save_position, Monitor, Rect};

/// `ui.window_frame` 下的窗口键。
pub const KEY_MAIN: &str = "main";
pub const KEY_SETTINGS: &str = "settings";

/// 落盘的窗口几何（`ui.window_frame.<key>`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameRecord {
    pub monitor_id: String,
    pub rel_x: f64,
    pub rel_y: f64,
    pub w: f64,
    pub h: f64,
}

impl FrameRecord {
    fn valid(&self) -> bool {
        [self.rel_x, self.rel_y, self.w, self.h]
            .iter()
            .all(|v| v.is_finite())
            && self.w > 0.0
            && self.h > 0.0
            && !self.monitor_id.is_empty()
    }
}

/// 读 `ui.window_frame.<key>`；缺失/null/类型不对/非法几何都当"没有记忆"。
pub fn record_from_config(cfg: &Config, key: &str) -> Option<FrameRecord> {
    let v = cfg.get(&format!("ui.window_frame.{key}"))?;
    let r: FrameRecord = serde_json::from_value(v.clone()).ok()?;
    r.valid().then_some(r)
}

/// 由窗口当前绝对几何生成记忆值（中心落在哪屏就归属哪屏）；几何非法返回 `None`。
pub fn record_of(win: Rect, monitors: &[Monitor]) -> Option<FrameRecord> {
    if !(win.w.is_finite() && win.h.is_finite() && win.w > 0.0 && win.h > 0.0) {
        return None;
    }
    let p = save_position(win, monitors)?;
    Some(FrameRecord {
        monitor_id: p.monitor_id,
        rel_x: p.rel_x,
        rel_y: p.rel_y,
        w: win.w,
        h: win.h,
    })
}

/// 解析后的实际几何。
#[derive(Debug, Clone, PartialEq)]
pub struct FramePlan {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// 记忆的显示器已不存在，已回落主屏居中。
    pub fell_back: bool,
    /// 回落时缺失的显示器 id（供 [`MissingNotice`]）。
    pub missing_monitor: Option<String>,
}

fn fin(v: f64, d: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        d
    }
}

/// 记忆 → 实际几何。`min` 是窗口最小尺寸（规格表 `min_size`，没有就 `(0,0)`）。
/// 无记忆或无显示器返回 `None`。尺寸夹到 `[min, 所在屏尺寸]`，位置夹到窗口完整可见（窗口比屏大时贴左上角）。
pub fn resolve_frame(
    saved: Option<&FrameRecord>,
    min: (f64, f64),
    monitors: &[Monitor],
) -> Option<FramePlan> {
    let s = saved.filter(|s| s.valid())?;
    let primary = monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| monitors.first())?;
    let target = monitors.iter().find(|m| m.id == s.monitor_id);
    let m = target.unwrap_or(primary);
    let f = m.frame;
    let (min_w, min_h) = (fin(min.0, 0.0).max(0.0), fin(min.1, 0.0).max(0.0));
    // 尺寸先夹到屏内；屏比最小尺寸还小时以最小尺寸为准（贴左上角，用户能把它拖出来）。
    let w = s.w.min(f.w).max(min_w);
    let h = s.h.min(f.h).max(min_h);
    match target {
        Some(_) => {
            let pos = crate::overlay::SavedPosition {
                monitor_id: s.monitor_id.clone(),
                rel_x: s.rel_x,
                rel_y: s.rel_y,
            };
            let (x, y) = restore_position(&pos, (w, h), monitors)?;
            Some(FramePlan {
                x,
                y,
                w,
                h,
                fell_back: false,
                missing_monitor: None,
            })
        }
        None => {
            // 回落：主屏居中（窗口比屏大时贴左上角）。
            let max_x = (f.x + f.w - w).max(f.x);
            let max_y = (f.y + f.h - h).max(f.y);
            Some(FramePlan {
                x: (f.x + (f.w - w) / 2.0).clamp(f.x, max_x),
                y: (f.y + (f.h - h) / 2.0).clamp(f.y, max_y),
                w,
                h,
                fell_back: true,
                missing_monitor: Some(s.monitor_id.clone()),
            })
        }
    }
}

/// "同一块缺失的屏只提示一次"：缺失的屏 id 变了才再提示；该屏回来（`check(None)`）或 [`clear`](Self::clear) 后重新计。
#[derive(Debug, Clone, Default)]
pub struct MissingNotice {
    last: Option<String>,
}

impl MissingNotice {
    /// `missing` = 本次回落时缺失的屏 id（没回落传 `None`）。返回是否应提示。
    pub fn check(&mut self, missing: Option<String>) -> bool {
        let notify = missing.is_some() && missing != self.last;
        self.last = missing;
        notify
    }

    /// 用户重新摆放/重置后清掉。
    pub fn clear(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mon(id: &str, x: f64, y: f64, w: f64, h: f64, primary: bool) -> Monitor {
        Monitor {
            id: id.into(),
            frame: Rect { x, y, w, h },
            primary,
        }
    }

    fn two() -> Vec<Monitor> {
        vec![
            mon("A", 0.0, 0.0, 1440.0, 900.0, true),
            mon("B", 1440.0, 0.0, 1920.0, 1080.0, false),
        ]
    }

    fn rec(id: &str, rx: f64, ry: f64, w: f64, h: f64) -> FrameRecord {
        FrameRecord {
            monitor_id: id.into(),
            rel_x: rx,
            rel_y: ry,
            w,
            h,
        }
    }

    #[test]
    fn config_roundtrip_and_invalid_values_mean_no_memory() {
        let r = rec("B", 100.0, 50.0, 880.0, 600.0);
        let cfg = |v: serde_json::Value| {
            Config::from_value(json!({"schema_version": ptt_core::config::SCHEMA_VERSION, "ui": {"window_frame": {"main": v}}}))
                .unwrap()
        };
        assert_eq!(
            record_from_config(&cfg(serde_json::to_value(&r).unwrap()), KEY_MAIN),
            Some(r)
        );
        assert_eq!(
            record_from_config(&Config::default(), KEY_MAIN),
            None,
            "默认 null"
        );
        assert_eq!(record_from_config(&Config::default(), KEY_SETTINGS), None);
        // 坏值（缺字段/非正尺寸）当没有记忆
        assert_eq!(
            record_from_config(&cfg(json!({"monitor_id": "A"})), KEY_MAIN),
            None
        );
        assert_eq!(
            record_from_config(
                &cfg(json!({"monitor_id":"A","rel_x":0,"rel_y":0,"w":0,"h":10})),
                KEY_MAIN
            ),
            None
        );
    }

    #[test]
    fn record_of_assigns_monitor_by_center_and_stores_relative_position() {
        let r = record_of(
            Rect {
                x: 1540.0,
                y: 40.0,
                w: 880.0,
                h: 600.0,
            },
            &two(),
        )
        .unwrap();
        assert_eq!(r.monitor_id, "B");
        assert_eq!((r.rel_x, r.rel_y, r.w, r.h), (100.0, 40.0, 880.0, 600.0));
        assert!(record_of(
            Rect {
                x: f64::NAN,
                y: 0.0,
                w: 1.0,
                h: 1.0
            },
            &two()
        )
        .is_none());
        assert!(record_of(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 10.0
            },
            &two()
        )
        .is_none());
    }

    #[test]
    fn restores_on_the_same_screen_clamped_inside() {
        let p = resolve_frame(
            Some(&rec("B", 100.0, 50.0, 880.0, 600.0)),
            (760.0, 520.0),
            &two(),
        )
        .unwrap();
        assert_eq!((p.x, p.y, p.w, p.h), (1540.0, 50.0, 880.0, 600.0));
        assert!(!p.fell_back && p.missing_monitor.is_none());
        // 越界：位置夹回屏内、尺寸夹到屏尺寸
        let p = resolve_frame(
            Some(&rec("A", 1400.0, 880.0, 5000.0, 5000.0)),
            (760.0, 520.0),
            &two(),
        )
        .unwrap();
        assert_eq!((p.w, p.h), (1440.0, 900.0));
        assert_eq!((p.x, p.y), (0.0, 0.0));
        // 尺寸不得小于最小尺寸
        let p = resolve_frame(
            Some(&rec("A", 0.0, 0.0, 10.0, 10.0)),
            (760.0, 520.0),
            &two(),
        )
        .unwrap();
        assert_eq!((p.w, p.h), (760.0, 520.0));
    }

    #[test]
    fn missing_screen_falls_back_to_primary_center_and_does_not_touch_memory() {
        let saved = rec("EXT", 100.0, 50.0, 880.0, 600.0);
        let before = saved.clone();
        let only_primary = vec![mon("A", 0.0, 0.0, 1440.0, 900.0, true)];
        let p = resolve_frame(Some(&saved), (760.0, 520.0), &only_primary).unwrap();
        assert!(p.fell_back);
        assert_eq!(p.missing_monitor.as_deref(), Some("EXT"));
        assert_eq!(
            (p.x, p.y, p.w, p.h),
            (280.0, 150.0, 880.0, 600.0),
            "主屏居中"
        );
        assert_eq!(saved, before, "回落不覆盖记忆");
        // 外接屏回来：同一份记忆自动回到原位
        let back = vec![
            mon("A", 0.0, 0.0, 1440.0, 900.0, true),
            mon("EXT", 1440.0, 0.0, 1920.0, 1080.0, false),
        ];
        let p = resolve_frame(Some(&saved), (760.0, 520.0), &back).unwrap();
        assert!(!p.fell_back);
        assert_eq!((p.x, p.y), (1540.0, 50.0));
    }

    #[test]
    fn no_memory_or_no_monitor_gives_none() {
        assert!(resolve_frame(None, (0.0, 0.0), &two()).is_none());
        assert!(resolve_frame(Some(&rec("A", 0.0, 0.0, 100.0, 100.0)), (0.0, 0.0), &[]).is_none());
        assert!(resolve_frame(
            Some(&rec("A", f64::NAN, 0.0, 100.0, 100.0)),
            (0.0, 0.0),
            &two()
        )
        .is_none());
    }

    #[test]
    fn missing_notice_fires_once_per_missing_screen() {
        let mut n = MissingNotice::default();
        assert!(!n.check(None));
        assert!(n.check(Some("EXT".into())), "第一次提示");
        assert!(!n.check(Some("EXT".into())), "同一块屏只提示一次");
        assert!(n.check(Some("EXT2".into())), "换一块缺失的屏再提示");
        assert!(!n.check(None));
        assert!(n.check(Some("EXT2".into())), "屏回来过之后再缺失，重新提示");
        n.clear();
        assert!(n.check(Some("EXT2".into())));
    }
}
