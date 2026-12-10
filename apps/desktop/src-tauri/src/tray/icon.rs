//! 菜单栏图标（票 07：设计四主形态 + 两叠加，状态只靠形状，不靠颜色）。
//!
//! 图标在运行时按 `IconSpec`（主形状 + 至多一个叠加）由本模块直接栅格化成 36×36（@2x，18pt）的单色 RGBA
//! 位图：RGB 恒为黑、信息全在透明度通道，配合 `icon_as_template(true)` 由系统随菜单栏浅/深外观自动反相。
//! 这样不需要任何新资源文件或图像库依赖，也不会出现“只靠颜色区分”。纯函数，可无 Tauri 运行时单测。
//!
//! 主形状（互斥，永远有且只有一个；优先级 运行关 > 一直说 > 工作中 > 待命，`docs/design/DESIGN.md` §2.1/§2.4）：
//! - 待命 = 双向箭头轮廓；
//! - 工作中 = 待命轮廓 + 底部短横（G16 只让这条短横随系统声音轻微起伏）；
//! - 一直说连续说话 = 实心麦克风（靠形状、不靠颜色或小点与工作中区分；G17 每句完成闪一次即止）；
//! - 运行关 = 空心圆角方块（停止符，U-26；不加角标/叉/颜色/第二元素）。
//!
//! 叠加（至多一个）：三角（有问题/受限）优先于红点（记录中）；任意时刻最多 1 个主形状 + 1 个叠加 = 2 个元素。
//! 运行关时记录不可用，故红点不出现，G16/G17 两条动态都不触发。
//!
//! 资产：同一形态的手改 SVG 在 `assets/tray-icon/`，测试逐态对照（`run_off_assets_have_no_dot_cross_or_colour`）。

use super::pill::Pill;
use crate::quick::{ListenState, PillDriver, PillLlm, PillPerm, TrayState};

/// 位图边长（像素）：18pt @2x。
pub const SIZE: usize = 36;
/// G17：一句完成后闪一下的时长（毫秒）；闪一次即止。
pub const G17_FLASH_MS: u64 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    /// 待命：双向箭头轮廓。
    Idle,
    /// 工作中：待命轮廓 + 底部短横。
    Working,
    /// 一直说连续说话：实心麦克风。
    AlwaysSpeak,
    /// 运行关：空心圆角方块（停止符）。
    RunOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Badge {
    None,
    /// 有问题 / 受限（三角）。
    Warn,
    /// 记录中（红点）。
    Record,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IconSpec {
    pub shape: Shape,
    pub badge: Badge,
}

/// 动态触发条件（只测触发，不测渲染帧）：G16 短横起伏幅度 + G17 闪一下。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Motion {
    /// 底部短横的垂直偏移（36×36 像素）。
    pub bar_bob: f32,
    /// 一直说“这一句已送出”闪一下（600ms 内为 true）。
    pub flash: bool,
}

/// 短横随音量起伏的最大幅度（36×36 像素，轻微、不改变占位）。
const BAR_BOB_MAX: f32 = 1.2;

impl Motion {
    /// G16/G17 触发条件（纯函数）：只有工作中随系统声音起伏、只有一直说闪一下；
    /// 运行关与待命都不触发任何动态。
    ///
    /// `since_sent_ms` 是“最近一句送出完成”到现在的毫秒数；没有句子完成时为 `None`。
    pub fn of(shape: Shape, sys_voiced: bool, sys_level: f32, since_sent_ms: Option<u64>) -> Self {
        match shape {
            Shape::Working if sys_voiced => Self {
                bar_bob: sys_level.clamp(0.0, 1.0) * BAR_BOB_MAX,
                flash: false,
            },
            Shape::AlwaysSpeak => Self {
                bar_bob: 0.0,
                flash: since_sent_ms.is_some_and(|ms| ms < G17_FLASH_MS),
            },
            Shape::Idle | Shape::Working | Shape::RunOff => Self::default(),
        }
    }
}

/// 上次自测要不要让图标带三角（N-305）：`problem` 才上；但若问题**全是**用户一点就能解除的“还差一步”
/// （`muted/stopped/listen_paused`——它们的现状已由各自的状态词表达），就不上，免得三角“粘”到下一次自测。
fn selftest_needs_badge(s: &crate::quick::SelftestSnap) -> bool {
    s.verdict.as_deref() == Some("problem")
        && (s.issues.is_empty()
            || s.issues
                .iter()
                .any(|i| !matches!(i.as_str(), "muted" | "stopped" | "listen_paused")))
}

/// 由完整状态 + 胶囊判定得到图标规格（纯函数）。
///
/// 主形状优先级（`docs/design/DESIGN.md` §2.4）：
/// `run.enabled=false` → 运行关 > 一直说（`speak.mode=auto`）> 工作中（旁听链路在跑）> 待命。
pub fn spec_of(st: &TrayState, pill: &Pill) -> IconSpec {
    // 票 15（WD-2）：一直说送出失败后已停，不得再声称「一直在翻」——离开一直说形状，按其余消费者回待命/工作中。
    // §6（2026-11-18 对照）：翻译链路不可用（未配置 / 断网 / Key 失效）、麦克风权限被拒、
    // 同传箱麦克风未安装时，一直说形状会声称「每句都在翻」而这项能力不存在——一律不进入该形状。
    let translate_unavailable =
        st.ai_unconfigured || st.translate_broken || st.offline || st.pill.llm == PillLlm::Down;
    let mic_unavailable =
        st.pill.mic_perm == PillPerm::Denied || st.pill.driver == PillDriver::Missing;
    let always_ok = st.speak_mode == "auto"
        && !st.speak.mic_failed
        && !translate_unavailable
        && !mic_unavailable;
    let shape = if !st.run_enabled {
        Shape::RunOff
    } else if always_ok {
        Shape::AlwaysSpeak
    } else if st.listen == ListenState::On {
        Shape::Working
    } else {
        Shape::Idle
    };
    let needs_attention = pill.is_red()
        // 一直说任一单句送出失败即留痕（哪怕 1 句，WD-2）；问题解除（重开一直说）即消失。
        || st.speak.mic_failed
        || st.banner.is_some()
        // GE-2 / GD-2「都没有」落点：人不在自动停了记录，图标留一次事实痕迹，点开面板看到原因。
        || st.record_stopped.is_some()
        || st.listen == ListenState::Paused
        || st.offline
        // §6：翻译服务未配置 / 已断（Key 失效、连续失败）也是「你以为能用、其实用不了」。
        || st.ai_unconfigured
        || st.translate_broken
        || st.degraded.is_some()
        || !st.onboarding.done
        // 上次自测不通过（V2-8c：`TrayState.selftest.verdict == problem`）→ 三角角标；通过/无法确认不上角标（形状而非颜色）。
        || st.selftest.as_ref().is_some_and(selftest_needs_badge);
    // 叠加至多一个：三角 > 红点。运行关时记录不可用 → 红点不出现（U-26）。
    let badge = if needs_attention {
        Badge::Warn
    } else if st.record_on && shape != Shape::RunOff {
        Badge::Record
    } else {
        Badge::None
    };
    IconSpec { shape, badge }
}

// ---------------------------------------------------------------- 栅格化

/// 4×4 超采样的单通道覆盖率画布（0..1）。
struct Canvas {
    a: Vec<f32>,
}

const SS: usize = 4;

impl Canvas {
    fn new() -> Self {
        Self {
            a: vec![0.0; SIZE * SIZE],
        }
    }

    /// 以 `inside(x,y)`（像素坐标，浮点）计算覆盖率，返回每像素 0..1。
    fn coverage(inside: &dyn Fn(f32, f32) -> bool) -> Vec<f32> {
        let mut out = vec![0.0f32; SIZE * SIZE];
        let step = 1.0 / SS as f32;
        for py in 0..SIZE {
            for px in 0..SIZE {
                let mut hit = 0;
                for sy in 0..SS {
                    for sx in 0..SS {
                        let x = px as f32 + (sx as f32 + 0.5) * step;
                        let y = py as f32 + (sy as f32 + 0.5) * step;
                        if inside(x, y) {
                            hit += 1;
                        }
                    }
                }
                out[py * SIZE + px] = hit as f32 / (SS * SS) as f32;
            }
        }
        out
    }

    fn draw(&mut self, inside: &dyn Fn(f32, f32) -> bool) {
        for (a, c) in self.a.iter_mut().zip(Self::coverage(inside)) {
            *a = a.max(c);
        }
    }

    fn to_rgba(&self, alpha_scale: f32) -> Vec<u8> {
        let mut v = Vec::with_capacity(SIZE * SIZE * 4);
        for a in &self.a {
            let a = (a.clamp(0.0, 1.0) * alpha_scale).clamp(0.0, 1.0);
            v.extend_from_slice(&[0, 0, 0, (a * 255.0).round() as u8]);
        }
        v
    }
}

fn dist_seg(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (abx, aby) = (b.0 - a.0, b.1 - a.1);
    let (apx, apy) = (p.0 - a.0, p.1 - a.1);
    let len2 = abx * abx + aby * aby;
    let t = if len2 == 0.0 {
        0.0
    } else {
        ((apx * abx + apy * aby) / len2).clamp(0.0, 1.0)
    };
    let (cx, cy) = (a.0 + abx * t, a.1 + aby * t);
    ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt()
}

/// 圆角矩形的有符号距离（<0 在内）。
fn sd_rrect(p: (f32, f32), c: (f32, f32), half: (f32, f32), r: f32) -> f32 {
    let q = (
        (p.0 - c.0).abs() - half.0 + r,
        (p.1 - c.1).abs() - half.1 + r,
    );
    let outside = (q.0.max(0.0).powi(2) + q.1.max(0.0).powi(2)).sqrt();
    outside + q.0.max(q.1).min(0.0) - r
}

fn in_triangle(p: (f32, f32), a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let s = |p1: (f32, f32), p2: (f32, f32), p3: (f32, f32)| {
        (p1.0 - p3.0) * (p2.1 - p3.1) - (p2.0 - p3.0) * (p1.1 - p3.1)
    };
    let (d1, d2, d3) = (s(p, a, b), s(p, b, c), s(p, c, a));
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}

// 设计稿以 22×22 视口作画（`docs/design/DESIGN.md`），运行时按 SIZE 等比放大。
const DESIGN: f32 = 22.0;
const S: f32 = SIZE as f32 / DESIGN;

fn p(x: f32, y: f32) -> (f32, f32) {
    (x * S, y * S)
}

/// 以 22×22 设计坐标画一条圆头线段；`width` 也是设计坐标。
fn seg(c: &mut Canvas, a: (f32, f32), b: (f32, f32), width: f32, bob: f32) {
    let a = p(a.0, a.1 + bob);
    let b = p(b.0, b.1 + bob);
    let half = width * S / 2.0;
    c.draw(&move |x, y| dist_seg((x, y), a, b) <= half);
}

fn arrow(c: &mut Canvas, from: (f32, f32), to: (f32, f32), head1: (f32, f32), head2: (f32, f32)) {
    seg(c, from, to, 1.5, 0.0);
    seg(c, head1, to, 1.5, 0.0);
    seg(c, head2, to, 1.5, 0.0);
}

/// 待命轮廓：上箭头向右、下箭头向左（与设计样张 A 一致）。
fn idle_outline(c: &mut Canvas) {
    arrow(c, (4.0, 8.0), (16.0, 8.0), (13.5, 5.5), (13.5, 10.5));
    arrow(c, (18.0, 14.0), (6.0, 14.0), (8.5, 11.5), (8.5, 16.5));
}

/// 一直说：实心麦克风（胶囊 + 托架弧 + 立杆 + 底座）。
fn always_speak(c: &mut Canvas) {
    let capsule = p(11.0, 8.5);
    let half = (3.5 * S, 5.0 * S);
    let r = 3.5 * S;
    c.draw(&move |x, y| sd_rrect((x, y), capsule, half, r) <= 0.0);

    let center = p(11.0, 11.5);
    let radius = 5.5 * S;
    let half = 2.0 * S / 2.0;
    c.draw(&move |x, y| {
        let (dx, dy) = (x - center.0, y - center.1);
        dy >= 0.0 && ((dx * dx + dy * dy).sqrt() - radius).abs() <= half
    });

    seg(c, (11.0, 17.0), (11.0, 20.0), 2.0, 0.0);
    seg(c, (8.5, 20.0), (13.5, 20.0), 2.0, 0.0);
}

fn draw_shape(c: &mut Canvas, shape: Shape, motion: Motion) {
    // 短横起伏幅度从 36px 折算回 22 设计坐标。
    let bob = motion.bar_bob / S;
    match shape {
        Shape::Idle => idle_outline(c),
        Shape::Working => {
            idle_outline(c);
            seg(c, (8.0, 19.0), (14.0, 19.0), 1.5, bob);
        }
        Shape::AlwaysSpeak => always_speak(c),
        Shape::RunOff => {
            let center = p(11.0, 11.0);
            let half = (6.0 * S, 6.0 * S);
            let r = 2.5 * S;
            let stroke = 1.5 * S / 2.0;
            c.draw(&move |x, y| sd_rrect((x, y), center, half, r).abs() <= stroke);
        }
    }
}

fn draw_badge(c: &mut Canvas, badge: Badge) {
    match badge {
        Badge::None => {}
        // 三角：右上（与设计样张一致）。
        Badge::Warn => {
            let (a, b, t) = (p(17.0, 3.0), p(20.0, 9.0), p(14.0, 9.0));
            c.draw(&move |x, y| in_triangle((x, y), a, b, t));
        }
        // 红点：右下（与设计样张一致）。
        Badge::Record => {
            let center = p(17.0, 17.0);
            let r = 2.0 * S;
            c.draw(&move |x, y| {
                let (dx, dy) = (x - center.0, y - center.1);
                (dx * dx + dy * dy).sqrt() <= r
            });
        }
    }
}

/// 把规格渲染为 36×36 RGBA（RGB 恒黑，仅透明度携带信息）。静态形态，无动态。
pub fn render(spec: IconSpec) -> Vec<u8> {
    render_animated(spec, false, 0.0, None)
}

/// 按 G16/G17 触发条件渲染：`sys_voiced/sys_level` 来自**系统声音**（不是我的麦克风）；
/// `since_sent_ms` 是最近一句送出完成到现在的毫秒数（没有完成句时为 `None`）。
/// 运行关/待命不触发任何动态，见 [`Motion::of`]。
pub fn render_animated(
    spec: IconSpec,
    sys_voiced: bool,
    sys_level: f32,
    since_sent_ms: Option<u64>,
) -> Vec<u8> {
    render_motion(
        spec,
        Motion::of(spec.shape, sys_voiced, sys_level, since_sent_ms),
    )
}

/// 渲染并应用动态；`flash` 只在一直说闪一下时整体减淡（不改变形状与元素数）。
fn render_motion(spec: IconSpec, motion: Motion) -> Vec<u8> {
    let mut c = Canvas::new();
    draw_shape(&mut c, spec.shape, motion);
    draw_badge(&mut c, spec.badge);
    c.to_rgba(if motion.flash { 0.45 } else { 1.0 })
}

/// 悬停提示（05 `menu.tooltip`）：`同传箱 · {阶段} · {胶囊文案}`，有问题时追加 ` · {问题一句}`。
/// 阶段与字幕窗 HUD 读同一份 `TrayState.phase`（票 #134 6.1：只派生一次）。
pub fn tooltip(st: &TrayState, pill: &Pill) -> String {
    let pill_text = if pill.show_translate_on {
        format!("{} {}", pill.text, super::text("status.pill.tr_on_suffix"))
    } else {
        pill.text.clone()
    };
    let mut s = super::text("menu.tooltip")
        .replace("{phase}", &st.phase.label())
        .replace("{pill}", &pill_text);
    let problem = if pill.is_red() {
        pill.why.clone()
    } else {
        st.banner.as_ref().map(|b| b.text.clone())
    };
    if let Some(p) = problem {
        s.push_str(" · ");
        s.push_str(&p);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn alpha_sum(spec: IconSpec) -> u32 {
        render(spec).chunks(4).map(|p| u32::from(p[3])).sum()
    }

    const SHAPES: [Shape; 4] = [
        Shape::Idle,
        Shape::Working,
        Shape::AlwaysSpeak,
        Shape::RunOff,
    ];
    const BADGES: [Badge; 3] = [Badge::None, Badge::Warn, Badge::Record];

    fn tray_state() -> TrayState {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/quick/tray_state.idle.json");
        let mut st: TrayState =
            serde_json::from_str(&std::fs::read_to_string(path).expect("读 tray_state.idle.json"))
                .expect("夹具是合法 JSON");
        st.banner = None;
        st.ai_unconfigured = false;
        st.onboarding.done = true;
        st.onboarding.remaining = None;
        st.degraded = None;
        st.offline = false;
        st.record_on = false;
        st.stopped = false;
        st.speak_mode = "off".into();
        st.listen = ListenState::Off;
        st.run_enabled = true;
        st.pill.mic_ready = true;
        st.pill.mic_perm = crate::quick::PillPerm::Granted;
        st.pill.driver = crate::quick::PillDriver::Ok;
        st.pill.llm = crate::quick::PillLlm::Ok;
        st.selftest = None;
        st
    }

    fn spec(st: &TrayState) -> IconSpec {
        let pill = crate::tray::pill::derive(&st.pill);
        spec_of(st, &pill)
    }

    #[test]
    fn rgba_is_pure_black_with_alpha_only_so_template_inversion_works() {
        for s in SHAPES {
            for b in BADGES {
                let img = render(IconSpec { shape: s, badge: b });
                assert_eq!(img.len(), SIZE * SIZE * 4);
                assert!(img.chunks(4).all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0));
                assert!(
                    img.chunks(4).any(|p| p[3] > 200),
                    "{s:?}/{b:?} 必须有清晰的不透明像素"
                );
            }
        }
    }

    #[test]
    fn every_shape_badge_combination_is_visually_distinct_not_just_by_colour() {
        let mut seen = HashSet::new();
        for s in SHAPES {
            for b in BADGES {
                assert!(
                    seen.insert(render(IconSpec { shape: s, badge: b })),
                    "{s:?}/{b:?} 与别的组合像素完全相同"
                );
            }
        }
        assert_eq!(seen.len(), SHAPES.len() * BADGES.len());
    }

    #[test]
    fn four_main_shapes_are_mutually_exclusive_and_each_has_a_unique_shape() {
        let renders: HashSet<Vec<u8>> = SHAPES
            .iter()
            .map(|s| {
                render(IconSpec {
                    shape: *s,
                    badge: Badge::None,
                })
            })
            .collect();
        assert_eq!(renders.len(), 4, "四主形态必须两两不同（靠形状区分）");

        // 一直说必须比工作中的“轮廓 + 短横”明显更重：实心麦克风不是加个小点。
        let working = alpha_sum(IconSpec {
            shape: Shape::Working,
            badge: Badge::None,
        });
        let always = alpha_sum(IconSpec {
            shape: Shape::AlwaysSpeak,
            badge: Badge::None,
        });
        assert!(
            always > working * 3 / 2,
            "一直说（实心麦克风）必须比工作中（轮廓 + 短横）重得多：{always} vs {working}"
        );
    }

    #[test]
    fn always_speaking_and_working_never_produce_the_same_shape() {
        let mut st = tray_state();
        st.listen = ListenState::On;
        assert_eq!(spec(&st).shape, Shape::Working);
        st.speak_mode = "auto".into();
        assert_eq!(spec(&st).shape, Shape::AlwaysSpeak);
        assert_ne!(
            render(spec(&st)),
            render(IconSpec {
                shape: Shape::Working,
                badge: Badge::None,
            })
        );
    }

    #[test]
    fn main_shape_priority_is_run_off_then_always_speak_then_working_then_idle() {
        let mut st = tray_state();
        assert_eq!(spec(&st).shape, Shape::Idle);

        st.listen = ListenState::On;
        assert_eq!(spec(&st).shape, Shape::Working, "工作中盖过待命");

        st.speak_mode = "auto".into();
        assert_eq!(spec(&st).shape, Shape::AlwaysSpeak, "一直说盖过工作中");

        st.run_enabled = false;
        assert_eq!(spec(&st).shape, Shape::RunOff, "运行关优先级最高");

        st.run_enabled = true;
        st.speak_mode = "off".into();
        st.listen = ListenState::Off;
        assert_eq!(spec(&st).shape, Shape::Idle);
    }

    #[test]
    fn restricted_translation_or_mic_never_claims_always_speaking() {
        // §6：能力不可用时不得显示「一直说」形状（它声称每句都在翻）。
        fn assert_restricted(why: &str, break_it: impl Fn(&mut TrayState)) {
            let mut st = tray_state();
            st.speak_mode = "auto".into();
            assert_eq!(
                spec(&st).shape,
                Shape::AlwaysSpeak,
                "{why}：前提应能进入一直说"
            );
            break_it(&mut st);
            assert_ne!(
                spec(&st).shape,
                Shape::AlwaysSpeak,
                "{why}：受限时不得声称一直在翻"
            );
            assert_eq!(spec(&st).badge, Badge::Warn, "{why}：受限必须留三角");
        }
        assert_restricted("翻译未配置", |st| st.ai_unconfigured = true);
        assert_restricted("翻译断了", |st| st.translate_broken = true);
        assert_restricted("离线", |st| st.offline = true);
        assert_restricted("麦克风权限被拒", |st| {
            st.pill.mic_perm = PillPerm::Denied
        });
        assert_restricted("同传箱麦克风未安装", |st| {
            st.pill.driver = PillDriver::Missing
        });

        // 翻译链路读数未知（启动初期）不当作坏了，避免图标闪回待命。
        let mut st = tray_state();
        st.speak_mode = "auto".into();
        st.pill.llm = PillLlm::Unknown;
        assert_eq!(spec(&st).shape, Shape::AlwaysSpeak);
    }

    #[test]
    fn run_off_has_no_second_element_and_never_shows_the_record_dot() {
        let mut st = tray_state();
        st.run_enabled = false;
        // 记录开着也不出现红点：运行关时记录不可用（U-26）。
        st.record_on = true;
        assert_eq!(spec(&st).shape, Shape::RunOff);
        assert_eq!(spec(&st).badge, Badge::None);

        // 运行关 + 独立问题仍可叠加三角（§2.4 表）。
        st.pill.driver = crate::quick::PillDriver::Missing;
        assert_eq!(spec(&st).badge, Badge::Warn);

        // 运行关主形态本身不含角标 / 叉 / 第二元素：与“运行关 + 红点”这一组合不存在等价。
        let plain = render(IconSpec {
            shape: Shape::RunOff,
            badge: Badge::None,
        });
        let with_dot = render(IconSpec {
            shape: Shape::RunOff,
            badge: Badge::Record,
        });
        assert_ne!(plain, with_dot, "渲染层能区分，但 spec_of 永不产出该组合");
    }

    #[test]
    fn live_send_failure_leaves_a_triangle_trail_and_drops_the_always_speak_shape() {
        // 票 15 / WD-2：一直说任一单句送出失败（1 句也算）→ 图标留痕（三角），
        // 且不再声称「一直在翻」（离开一直说形状，按其余消费者回待命 / 工作中）。
        let mut st = tray_state();
        st.speak_mode = "auto".into();
        assert_eq!(spec(&st).shape, Shape::AlwaysSpeak);
        assert_eq!(spec(&st).badge, Badge::None);

        st.speak.mic_failed = true;
        assert_eq!(
            spec(&st).shape,
            Shape::Idle,
            "旁听没在跑 → 回待命（不是继续一直说形状）"
        );
        assert_eq!(spec(&st).badge, Badge::Warn, "失败留痕");

        st.listen = ListenState::On;
        assert_eq!(spec(&st).shape, Shape::Working, "旁听在跑 → 工作中");

        // 重开一直说（用户明确动作）→ 留痕消失、形状回一直说。
        st.speak.mic_failed = false;
        assert_eq!(spec(&st).shape, Shape::AlwaysSpeak);
        assert_eq!(spec(&st).badge, Badge::None);
    }

    #[test]
    fn record_stopped_leaves_a_warning_trace_on_the_icon() {
        let mut st = tray_state();
        st.record_on = false;
        st.record_stopped = Some(crate::quick::RecordStopped {
            reason: "idle".into(),
            text: "长时间没有操作，记录已停止".into(),
        });
        assert_eq!(spec(&st).badge, Badge::Warn, "人不在停记录必须留痕");
    }

    #[test]
    fn at_most_two_elements_and_triangle_beats_record() {
        let mut st = tray_state();
        st.record_on = true;
        assert_eq!(spec(&st).badge, Badge::Record, "只开记录 → 红点");

        st.pill.driver = crate::quick::PillDriver::Missing;
        assert_eq!(spec(&st).badge, Badge::Warn, "三角优先于红点");

        // 叠加是一个枚举值：结构上永远至多 1 个叠加 = 1 主形状 + 1 叠加 = 2 元素。
        for s in SHAPES {
            let spec = IconSpec {
                shape: s,
                badge: Badge::Warn,
            };
            assert!(matches!(
                spec.badge,
                Badge::None | Badge::Warn | Badge::Record
            ));
        }
    }

    #[test]
    fn motion_triggers_only_where_the_design_allows() {
        // G16：只有工作中 + 系统有声音才让短横起伏；静音不动、一直说/待命/运行关都不动。
        assert_eq!(Motion::of(Shape::Working, false, 1.0, None).bar_bob, 0.0);
        assert!(Motion::of(Shape::Working, true, 1.0, None).bar_bob > 0.0);
        assert!(Motion::of(Shape::Working, true, 0.4, None).bar_bob < BAR_BOB_MAX);
        for s in [Shape::Idle, Shape::AlwaysSpeak, Shape::RunOff] {
            assert_eq!(
                Motion::of(s, true, 1.0, Some(0)).bar_bob,
                0.0,
                "{s:?} 不得出现短横起伏"
            );
        }

        // G17：只有一直说、且一句刚完成（<600ms）才闪一下；600ms 之后不闪。
        assert!(Motion::of(Shape::AlwaysSpeak, false, 0.0, Some(0)).flash);
        assert!(Motion::of(Shape::AlwaysSpeak, false, 0.0, Some(G17_FLASH_MS - 1)).flash);
        assert!(!Motion::of(Shape::AlwaysSpeak, false, 0.0, Some(G17_FLASH_MS)).flash);
        assert!(!Motion::of(Shape::AlwaysSpeak, false, 0.0, None).flash);
        for s in [Shape::Idle, Shape::Working, Shape::RunOff] {
            assert!(
                !Motion::of(s, true, 1.0, Some(0)).flash,
                "{s:?} 不得闪动（运行关两条动态都不出现）"
            );
        }
    }

    #[test]
    fn badges_sit_in_their_own_corners_and_never_change_the_main_shape_area() {
        // 三角在右上、红点在右下：两者只改各自象限，不改主形状的左半区。
        let base = render(IconSpec {
            shape: Shape::Idle,
            badge: Badge::None,
        });
        for (badge, upper) in [(Badge::Warn, true), (Badge::Record, false)] {
            let with = render(IconSpec {
                shape: Shape::Idle,
                badge,
            });
            for (i, (a, b)) in base.chunks(4).zip(with.chunks(4)).enumerate() {
                if a[3] != b[3] {
                    let (x, y) = (i % SIZE, i / SIZE);
                    assert!(x >= 14, "{badge:?} 只改右侧，({x},{y}) 被改");
                    if upper {
                        assert!(y <= 18, "{badge:?} 在右上，({x},{y}) 被改");
                    } else {
                        assert!(y >= 14, "{badge:?} 在右下，({x},{y}) 被改");
                    }
                }
            }
        }
    }

    /// 资产逐态对照（U-26 资产验收断言）：手改 SVG 与渲染四主形态 + 两叠加一一存在；
    /// 运行关资产必须是空心圆角方块，且没有红点、叉、颜色变化或第二元素。
    #[test]
    fn run_off_assets_have_no_dot_cross_or_colour() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/tray-icon");
        let read = |name: &str| {
            std::fs::read_to_string(dir.join(name)).unwrap_or_else(|e| panic!("缺资产 {name}：{e}"))
        };
        for name in [
            "idle.svg",
            "working.svg",
            "always-speaking.svg",
            "run-off.svg",
            "badge-record.svg",
            "badge-warn.svg",
            "run-off-warn.svg",
        ] {
            let svg = read(name);
            assert!(
                svg.contains("viewBox=\"0 0 22 22\""),
                "{name} 必须是 22×22 视口"
            );
            assert!(
                svg.contains("currentColor"),
                "{name} 必须用模板色（不写死色值）"
            );
            assert!(
                !has_hex_colour(&svg) && !svg.contains("rgb("),
                "{name} 不得写死颜色（深浅菜单栏都要可读）"
            );
        }

        let run_off = read("run-off.svg");
        assert!(run_off.contains("<rect"), "运行关必须是方块轮廓");
        assert!(run_off.contains("rx="), "运行关必须是圆角方块（停止符）");
        assert!(run_off.contains("fill=\"none\""), "运行关必须是空心");
        assert!(!run_off.contains("<circle"), "运行关不得出现红点");
        assert!(!run_off.contains("<path"), "运行关不得出现叉/箭头/第二元素");

        let run_off_warn = read("run-off-warn.svg");
        assert!(
            run_off_warn.contains("<polygon") || run_off_warn.contains("<path"),
            "运行关 + 三角必须是一个叠加（三角）"
        );
        assert!(!run_off_warn.contains("<circle"), "运行关不得出现红点");

        // 四主形态资产各一个，叠加以独立文件提供。
        for name in ["idle.svg", "working.svg", "always-speaking.svg"] {
            assert!(!read(name).is_empty(), "{name} 不能为空");
        }
    }

    fn has_hex_colour(svg: &str) -> bool {
        svg.contains("=\"#")
    }

    /// HUD-1：托盘 tooltip 与字幕窗 HUD 读同一个 `TrayState.phase`，四态都叫同一个既有词条。
    #[test]
    fn tooltip_names_the_same_pipeline_phase_as_the_hud() {
        use crate::quick::HudPhase;
        let mut st = tray_state();
        for (phase, key) in [
            (HudPhase::Idle, "status.idle"),
            (HudPhase::Listening, "status.listening"),
            (HudPhase::Translating, "status.translating"),
            (HudPhase::Speaking, "status.speaking"),
        ] {
            st.phase = phase;
            let pill = crate::tray::pill::derive(&st.pill);
            let tip = tooltip(&st, &pill);
            let label = crate::tray::text(key);
            assert!(tip.contains(&label), "{phase:?} 的阶段文案缺失：{tip}");
            assert!(!tip.contains('{'), "占位符没替换干净：{tip}");
        }
    }
}
