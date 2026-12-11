//! 端到端（e2e）测试钩子（backlog N-971/N-972；契约见 `spec/ipc/18-e2e-hooks.md`，用法见 `tests/e2e/README.md`）。
//!
//! **默认构建与发布包不含**：整个实现只在 `--features e2e-hooks` 下编译（`active` 模块）；缺省特性下只剩下面几个空函数
//! （`inert`），调用点（`ipc_events::UiOut::emit`、`platform::services`、`composition::translator`、`lib::run`）无需 `cfg`。
//! 即使编进去，也要环境变量 `PTT_E2E=1` 显式开启，再按钩子各自的变量启用：
//!
//! | 钩子 | 环境变量 | 作用 |
//! |---|---|---|
//! | H1 事件落盘 | `PTT_E2E_SINK=<路径>` | 选定 IPC 事件 + 毫秒时间戳写 NDJSON（识别/翻译文本**只进此文件**，不进 tracing） |
//! | H2 动作注入 | `PTT_E2E_CTRL=<路径>` | 轮询该文件新增的 NDJSON 行，走与热键/按钮同一条内部入口（`speak::commands`） |
//! | H3 麦克风 wav | `PTT_E2E_MIC_WAV=<wav 路径或 silence>` | 用 wav 按真实时钟代替麦克风采集（`mic_feed` 动作可随时换文件） |
//! | H4 桩翻译 | `PTT_E2E_TRANSLATE_MAP=<json 路径>` | 固定“源文→译文”映射，零网络零 Key；可注入延迟/故障 |
//! | H6 自动自测抑制 | `PTT_E2E_NO_SELFTEST=1` | 后端自动触发直接拒绝；并经 `get_platform_caps.e2e_no_selftest` 让前端跳过页面进入的 `if_stale` 自测 |
//! | H7 朗读输出指定 | `PTT_E2E_TTS_OUT=<输出设备名>` | 把旁听朗读强制送到该设备并绕过“耳机类/非虚拟”安全闸，供 M2 从 BlackHole 录回朗读音 |
//! | H9 权限状态覆盖 | `PTT_E2E_PERM_OVERRIDE=denied\|not_determined\|granted` | 把权限读取结果固定为该状态（`PermissionManager::state`/`verify` 同源），并重建麦克风/房间麦让 `MicCapture::start` 内部的「Denied 不开设备」判定也读覆盖值；供用例在不改真实 TCC 的前提下断言各授权态与真实采集结果 |
//! | 引擎打点（N-1156） | `PTT_E2E=1`（随总闸） | 每次真正合成前记一条 `stage=tts_engine` 日志：`lang` + 解析后的槽来源（melo/vctk/kokoro/system），不含文本；e2e 报告据此断言实际出声来源 |
//!
//! 路径限制：`PTT_E2E_SINK/CTRL` 必须是绝对路径、不含 `..`，且位于系统临时目录之下或某个 `.cache/e2e/` 目录之下（见 [`path_allowed`]）。
//! 铁律：本模块**不得**把识别/翻译文本写进 tracing（`logging.rs` 字段白名单不动）。

use ptt_translate::{TranslateError, TranslateResponse};

/// 桩翻译的一次结果（延迟由调用方在异步里睡）。
#[derive(Debug)]
pub struct StubOutcome {
    pub delay_ms: u64,
    pub result: Result<TranslateResponse, TranslateError>,
}

/// 路径是否允许作钩子文件（纯函数，任何平台可测）：绝对、无 `..`，且在 `tmp` 之下或含连续的 `.cache`/`e2e` 目录。
pub fn path_allowed(p: &std::path::Path, tmp: &std::path::Path) -> bool {
    use std::path::Component;
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    if p.starts_with(tmp) {
        return true;
    }
    let names: Vec<_> = p
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    names.windows(2).any(|w| w[0] == ".cache" && w[1] == "e2e")
}

/// 译文映射键归一：去空白与中英文标点、转小写（ASR 的标点/大小写差异不应让桩翻译未命中）。
pub fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_whitespace()
                && !c.is_ascii_punctuation()
                && !"，。！？、；：“”‘’（）《》…—".contains(*c)
        })
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(feature = "e2e-hooks")]
mod active;
#[cfg(feature = "e2e-hooks")]
pub use active::*;

#[cfg(not(feature = "e2e-hooks"))]
mod inert;
#[cfg(not(feature = "e2e-hooks"))]
pub use inert::*;

/// H4 桩映射的模糊命中上限（N-1137）：归一后 CER ≤ 0.5 视为同一句。
///
/// 依据：2026-11-19 M2-a 实测偏差 0.235；2026-11-25 复测 en_0 夹具，真机 ASR 漂移更大——
/// 归一字符 CER 实测最高 0.306（词级 `subtitle_error` 达 0.4444，N-1057 模型天花板），
/// 如 `Flee sandy report before the meeting starts.`。0.3 阈值对此没有真实余量（0.306 直接落 `default`，
/// 0.286 只差 0.014），5 次真机运行里约 1/5 的 M2-a 误红。取 0.5 后仍与最近的**不同**夹具
/// （跨句归一 CER ≥ 0.63）留 0.13 余量，不会并句。
/// 该桩只用于 e2e 路径验证，产品翻译不经此处；M2-a/M1-b 的 `translated == STUB[...]` 断言仍防误命中。
pub const STUB_FUZZY_MAX_CER: f64 = 0.5;

/// 归一后字符错误率：编辑距离 / 较长串长度（两串皆空 = 0）。
pub fn char_error_rate(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let max = a.len().max(b.len());
    if max == 0 {
        return 0.0;
    }
    // 滚动一维 DP，O(min) 内存。
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()] as f64 / max as f64
}

/// 桩映射选条：先精确，再取 CER ≤ [`STUB_FUZZY_MAX_CER`] 中最近的一条。
///
/// `key` 与 `map` 的键都须已过 [`normalize`]；返回值首项是命中方式（`exact`/`fuzzy`），
/// 供 `e2e_stub_translate` 事件记录，便于用例断言“没有静默退化为 default”。
pub fn pick_stub<'a>(key: &str, map: &'a [(String, String)]) -> Option<(&'static str, &'a str)> {
    if let Some((_, dst)) = map.iter().find(|(k, _)| k == key) {
        return Some(("exact", dst.as_str()));
    }
    map.iter()
        .map(|(k, dst)| (char_error_rate(key, k), dst.as_str()))
        .filter(|(cer, _)| *cer <= STUB_FUZZY_MAX_CER)
        .min_by(|(x, _), (y, _)| x.total_cmp(y))
        .map(|(_, dst)| ("fuzzy", dst))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn path_allowed_accepts_tmp_and_cache_e2e_only() {
        let tmp = Path::new("/var/folders/x/T");
        assert!(path_allowed(
            Path::new("/var/folders/x/T/a/sink.ndjson"),
            tmp
        ));
        assert!(path_allowed(
            Path::new("/repo/.cache/e2e/20261106/sink.ndjson"),
            tmp
        ));
        assert!(!path_allowed(Path::new("/etc/passwd"), tmp));
        assert!(!path_allowed(Path::new("/Users/u/.cache/other/x"), tmp));
        assert!(!path_allowed(Path::new("relative/sink"), tmp));
        assert!(!path_allowed(
            Path::new("/var/folders/x/T/../../etc/x"),
            tmp
        ));
    }

    #[test]
    fn normalize_ignores_punctuation_case_and_spaces() {
        assert_eq!(
            normalize("请在明天，会议开始之前 把报告发给我。"),
            "请在明天会议开始之前把报告发给我"
        );
        assert_eq!(normalize("Hello, World!"), "helloworld");
    }

    #[test]
    fn char_error_rate_is_edit_distance_over_longer_len() {
        assert_eq!(char_error_rate("abc", "abc"), 0.0);
        assert_eq!(char_error_rate("", ""), 0.0);
        assert!((char_error_rate("abc", "abd") - 1.0 / 3.0).abs() < 1e-9);
        // 单字符替换：编辑距离 1 / 长度 3。
        assert!((char_error_rate("abc", "xbc") - 1.0 / 3.0).abs() < 1e-9);
        assert!((char_error_rate("abcd", "abce") - 0.25).abs() < 1e-9);
        assert_eq!(char_error_rate("abc", ""), 1.0);
    }

    #[test]
    fn pick_stub_prefers_exact_then_fuzzy_under_threshold() {
        let map = vec![
            (
                normalize("The technical team has finished the interface integration."),
                "技术团队已经完成了接口集成。".to_string(),
            ),
            (
                normalize("We need to increase the budget by ten percent."),
                "我们需要把预算增加百分之十。".to_string(),
            ),
        ];
        // 精确命中。
        let (kind, dst) = pick_stub(
            &normalize("We need to increase the budget by ten percent."),
            &map,
        )
        .expect("exact hit");
        assert_eq!(kind, "exact");
        assert!(dst.starts_with("我们需要"));
        // 丢一个词（`increase` 被 ASR 听成 `increse`）：CER 很小，模糊命中。
        let (kind, dst) = pick_stub(
            &normalize("We need to increse the budget by ten percent."),
            &map,
        )
        .expect("fuzzy hit");
        assert_eq!(kind, "fuzzy");
        assert!(dst.starts_with("我们需要"));
        // 完全不同的话：不命中，交由 `default` 兜底。
        assert!(pick_stub(&normalize("Good morning everyone, let us begin."), &map).is_none());
    }

    #[test]
    fn pick_stub_matches_real_asr_drift_of_en0_fixture() {
        // 2026-11-19 M2-a 实测：归一后 CER = 0.235（丢 "me"/"tomorrow" 各有拼写偏差），
        // 落在 0.3 阈值内；这条回归防止阈值被误调小后 M2-a 又静默退化。
        let fixture = normalize("Please send me the report before the meeting starts tomorrow.");
        let asr = normalize("Pleae sendhe report before the meeting starts.");
        assert!((char_error_rate(&asr, &fixture) - 0.235).abs() < 0.01);
        let map = vec![(
            fixture.clone(),
            "请在明天会议开始之前把报告发给我。".to_string(),
        )];
        let (kind, dst) = pick_stub(&asr, &map).expect("fuzzy hit on real ASR drift");
        assert_eq!(kind, "fuzzy");
        assert!(dst.starts_with("请在明天"));

        // 2026-11-25 复测：真机 ASR 漂移更大——同一句式被识别成
        // `Flee sandy report before the meeting starts.`（归一 CER 0.333，词级 subtitle_error 0.4444），
        // 旧阈值 0.3 下直接落 `default`，M2-a 约 1/5 误红。0.5 下必须命中。
        let worse = normalize("Flee sandy report before the meeting starts.");
        assert!((char_error_rate(&worse, &fixture) - 0.333).abs() < 0.01);
        let (kind, _) = pick_stub(&worse, &map).expect("fuzzy hit on worst observed ASR drift");
        assert_eq!(kind, "fuzzy");

        // 上限边界：再差一些（丢词 + 拼写漂移，归一 CER≈0.44）仍须命中——0.5 的余量要有意义。
        let heavy = normalize("Flee sandy reports before meeting start");
        assert!((char_error_rate(&heavy, &fixture) - 0.431).abs() < 0.02);
        let (kind, _) = pick_stub(&heavy, &map).expect("fuzzy hit at the 0.44 drift boundary");
        assert_eq!(kind, "fuzzy");

        // 反向边界：CER > 0.5 的无关句不得命中，防止阈值被无限放大到失去区分力。
        let unrelated = normalize("Good morning everyone, let us begin.");
        assert!(char_error_rate(&unrelated, &fixture) > 0.5);
        assert!(
            pick_stub(&unrelated, &map).is_none(),
            "CER > 0.5 的无关句不该被模糊命中"
        );
    }

    #[test]
    fn default_build_has_no_hooks() {
        // 缺省特性下钩子是空实现：发布包的“不含”断言见 scripts/check-e2e-hooks-absent.sh。
        if !cfg!(feature = "e2e-hooks") {
            assert!(!enabled());
        }
    }
}
