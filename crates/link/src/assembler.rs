//! 转写装配：把 Gemini 的增量转写（原文 / 译文两路）装成「草稿 → 定稿 / 取消」，
//! 并给出**方案内段序号 `origin`** 与 `stable_len`。
//!
//! `origin` 的语义是「第几个回合」，不是「第几条到达的消息」：两条转写通道会交错到达，
//! 同一回合里两路共享同一个 `origin`（`spec/ipc/19-link-schemes.md`）。Gemini 不提供回合 id，
//! 因此以 `turnComplete` / `generationComplete` / `interrupted` 作为回合边界。
//!
//! **实测（2026-11-26，ADC + translate 模式）**：连续送音频时服务端只发
//! `serverContent.generationComplete`，**不发** `turnComplete`；若只认 `turnComplete`，
//! 真实会话永远不会出定稿。两者都当回合边界；同一回合若两条都到，第二条因回合已清空
//! 而成为 no-op（`origin` 不会跳号）。

use std::sync::Arc;

use crate::protocol::ServerEvent;

/// 句末标点：出现即视为一句结束（云端以它做回合边界，见模块文档）。
pub const SENTENCE_END_CHARS: &str = "。！？!?…；;.";

/// 无标点时的静音判句阈值：距最后一条转写超过它就把在途回合定稿。
pub const IDLE_FINALIZE_MS: u64 = 1_500;

/// 误打断恢复窗口（卡 20）：服务端报 `interrupted` 后，同一句的续推在这个窗口内接回原
/// `(origin, utt_id)` 行；超过或遇到新的回合边界才认作新句。取 LiveKit
/// `false_interruption_timeout=2.0s`（研究记录「打断与端点」段）。
pub const INTERRUPT_RECOVERY_MS: u64 = 2_000;

/// 快照式转写的最小前缀长度：上一段达到它、且新片以它为前缀才判为「整段快照」。
/// 取 6 个字符：短句重复（「对。」「好的。」）不会被误判为快照。
pub const SNAPSHOT_PREFIX_MIN: usize = 6;

/// `text` 是否以句末标点收尾（忽略尾部空白）。
pub fn ends_sentence(text: &str) -> bool {
    text.trim_end()
        .chars()
        .next_back()
        .is_some_and(|c| SENTENCE_END_CHARS.contains(c))
}

/// 文本归一化（生产 = 平台 ICU 繁转简；测试 = 恒等或小表）。
/// 放在事件层之前：合约要求上屏/入记录前中文已是简体（研究记录 §7）。
pub trait TextNormalizer: Send + Sync {
    fn normalize(&self, text: &str) -> String;
}

/// 恒等归一化（英文/已简体场景）。
#[derive(Debug, Default, Clone, Copy)]
pub struct IdentityNormalizer;

impl TextNormalizer for IdentityNormalizer {
    fn normalize(&self, text: &str) -> String {
        text.to_owned()
    }
}

/// 字幕位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// 原文（Gemini `inputTranscription`）。
    Source,
    /// 译文（Gemini `outputTranscription`）。
    Translation,
}

impl Lane {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Translation => "translation",
        }
    }
}

/// 草稿：整段快照（非 delta），供前端整段替换（卡 07）。
#[derive(Clone, PartialEq, Eq)]
pub struct Draft {
    pub lane: Lane,
    pub origin: u32,
    /// 该回合到目前為止的完整文本。
    pub text: String,
    /// 已稳定字符数（UTF-16 code unit；前端字符串下标同口径）。
    pub stable_len: u32,
}

// 红线 2：转写文本不得进日志/诊断包，Debug 只打长度。
impl std::fmt::Debug for Draft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Draft")
            .field("lane", &self.lane)
            .field("origin", &self.origin)
            .field("text_chars", &self.text.chars().count())
            .field("stable_len", &self.stable_len)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Final {
    pub lane: Lane,
    pub origin: u32,
    pub text: String,
    /// 这一句在被打断时收尾（已推送部分照常定稿，不整句丢弃；卡 20）。
    pub interrupted: bool,
}

// 红线 2：同上，不打印转写文本。
impl std::fmt::Debug for Final {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Final")
            .field("lane", &self.lane)
            .field("origin", &self.origin)
            .field("text_chars", &self.text.chars().count())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancel {
    pub lane: Lane,
    pub origin: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    Draft(Draft),
    Final(Final),
    Cancel(Cancel),
}

/// 一个回合的累积状态。
#[derive(Default)]
struct Turn {
    source: String,
    translation: String,
    /// 豆包：该路已收到 `*SubtitleEnd`（整句文本已到齐）。
    source_done: bool,
    translation_done: bool,
}

impl Turn {
    fn lane_mut(&mut self, lane: Lane) -> &mut String {
        match lane {
            Lane::Source => &mut self.source,
            Lane::Translation => &mut self.translation,
        }
    }

    fn lane(&self, lane: Lane) -> &str {
        match lane {
            Lane::Source => &self.source,
            Lane::Translation => &self.translation,
        }
    }

    fn is_empty(&self) -> bool {
        self.source.is_empty() && self.translation.is_empty()
    }
}

/// 判句方言：同一装配器服务两家供应商，句边界规则按供应商参数化（票 25）。
///
/// Gemini 的句边界有三套（服务端回合事件、句末标点、1.5s 静音兜底）；
/// 豆包 AST 2.0 的唯一句边界是 `*End`（`*Response` 只是一片），不得借用 Gemini 规则。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SentenceDialect {
    /// Gemini：服务端回合事件 + 句末标点 + 静音兜底。
    Gemini,
    /// 豆包：只有 `*End` 定稿。`translation_lane=false` 表示 s2t——只有原文路会到 `*End`。
    Doubao { translation_lane: bool },
}

/// 打断后的恢复现场：被打断回合的 origin 与已推送文本，窗口内续推要接回它（卡 20）。
struct Recovery {
    origin: u32,
    turn: Turn,
    at_ms: u64,
}

/// 转写装配器。单方向单会话一个实例；重连后 `origin` **不清零**（同一方案内单调），
/// 由调用方保留实例。
pub struct Assembler {
    normalizer: Arc<dyn TextNormalizer>,
    dialect: SentenceDialect,
    origin: u32,
    turn: Turn,
    recovery: Option<Recovery>,
}

impl Assembler {
    /// Gemini 方言（既有调用点默认行为，一字不改）。
    pub fn new(normalizer: Arc<dyn TextNormalizer>) -> Self {
        Self::with_dialect(normalizer, SentenceDialect::Gemini)
    }

    pub fn with_dialect(normalizer: Arc<dyn TextNormalizer>, dialect: SentenceDialect) -> Self {
        Self {
            normalizer,
            dialect,
            origin: 0,
            turn: Turn::default(),
            recovery: None,
        }
    }

    /// 豆包方言：唯一句边界是 `*End`；`translation_lane` 表示另一路是否也会到 `*End`。
    pub fn doubao(normalizer: Arc<dyn TextNormalizer>, translation_lane: bool) -> Self {
        Self::with_dialect(normalizer, SentenceDialect::Doubao { translation_lane })
    }

    pub fn with_identity() -> Self {
        Self::new(Arc::new(IdentityNormalizer))
    }

    pub fn dialect(&self) -> SentenceDialect {
        self.dialect
    }

    pub fn origin(&self) -> u32 {
        self.origin
    }

    /// 追加原文转写；返回草稿快照。`now_ms` 用于误打断恢复窗口判定（与 `tick` 同一时钟）。
    pub fn input_text(&mut self, text: &str, now_ms: u64) -> Option<Update> {
        self.append(Lane::Source, text, now_ms)
    }

    /// 追加译文转写；返回草稿快照。
    pub fn output_text(&mut self, text: &str, now_ms: u64) -> Option<Update> {
        self.append(Lane::Translation, text, now_ms)
    }

    /// 窗口内续推：接回被打断的原 `(origin, utt_id)` 行，不新起一行（卡 20）。
    fn reopen_if_recovering(&mut self, now_ms: u64) {
        let Some(r) = self.recovery.take() else {
            return;
        };
        if now_ms.saturating_sub(r.at_ms) <= INTERRUPT_RECOVERY_MS {
            self.origin = r.origin;
            self.turn = r.turn;
        }
        // 窗口外：origin 已在打断时推进，续推按新句处理。
    }

    fn append(&mut self, lane: Lane, text: &str, now_ms: u64) -> Option<Update> {
        let normalized = self.normalizer.normalize(text);
        if normalized.is_empty() {
            return None;
        }
        self.reopen_if_recovering(now_ms);
        let origin = self.origin;
        let buf = self.turn.lane_mut(lane);
        // 转写有两种投递形态（2026-11-26 实测）：translate 模型的 input/output 都是
        // 增量 delta；通用 Live 模型的 inputTranscription 是「到目前为止的整段」快照。
        // 判别：新片以上一整段为前缀且上一段够长 → 当快照整段替换，否则追加。
        // 快照替换是幂等的：同一快照重复到达不会产生重复文本。
        if buf.chars().count() >= SNAPSHOT_PREFIX_MIN && normalized.starts_with(buf.as_str()) {
            *buf = normalized;
        } else {
            buf.push_str(&normalized);
        }
        Some(Update::Draft(self.draft(lane, origin)))
    }

    fn draft(&self, lane: Lane, origin: u32) -> Draft {
        let text = self.turn.lane(lane).to_owned();
        Draft {
            lane,
            origin,
            stable_len: utf16_len(&text),
            text,
        }
    }

    /// 回合结束：两路各自出一条定稿（空路不出），随后 `origin` +1。
    /// 返回顺序固定「原文在前、译文在后」，与 `spec/ipc` 的双路语义一致。
    pub fn turn_complete(&mut self) -> Vec<Update> {
        if self.turn.is_empty() {
            self.turn = Turn::default();
            return Vec::new();
        }
        self.recovery = None;
        let origin = self.origin;
        let mut out = Vec::new();
        for lane in [Lane::Source, Lane::Translation] {
            let text = self.turn.lane(lane);
            if !text.is_empty() {
                out.push(Update::Final(Final {
                    lane,
                    origin,
                    text: text.to_owned(),
                    interrupted: false,
                }));
            }
        }
        self.turn = Turn::default();
        self.origin = self.origin.saturating_add(1);
        out
    }

    /// 被打断（卡 20）：在途句按「收尾」处理——已推送两路照常定稿并标 `interrupted=true`，
    /// 不整句丢弃；保留恢复窗口内接回原行的现场（见 [`Self::reopen_if_recovering`]）。
    pub fn interrupted_at(&mut self, now_ms: u64) -> Vec<Update> {
        if self.turn.is_empty() {
            self.recovery = None;
            return Vec::new();
        }
        let origin = self.origin;
        let mut out = Vec::new();
        for lane in [Lane::Source, Lane::Translation] {
            if !self.turn.lane(lane).is_empty() {
                out.push(Update::Final(Final {
                    lane,
                    origin,
                    text: self.turn.lane(lane).to_owned(),
                    interrupted: true,
                }));
            }
        }
        self.recovery = Some(Recovery {
            origin,
            turn: std::mem::take(&mut self.turn),
            at_ms: now_ms,
        });
        self.origin = self.origin.saturating_add(1);
        out
    }

    /// 断线/停止：在途回合按「明确取消」处理（句边界规则），不把半句带到下一方案。
    /// 与打断不同：这是客户端主动丢句，不是「用户插话时照常收尾」。
    pub fn abandon(&mut self) -> Vec<Update> {
        self.recovery = None;
        if self.turn.is_empty() {
            return Vec::new();
        }
        let origin = self.origin;
        let mut out = Vec::new();
        for lane in [Lane::Source, Lane::Translation] {
            if !self.turn.lane(lane).is_empty() {
                out.push(Update::Cancel(Cancel { lane, origin }));
            }
        }
        self.turn = Turn::default();
        self.origin = self.origin.saturating_add(1);
        out
    }

    /// 把一条服务端事件喂进装配器；非文本/回合事件返回空。`now_ms` 与 [`Self::tick`] 同一时钟。
    ///
    /// 回合边界按方言：Gemini 为服务端 `turnComplete` / `generationComplete`、句末标点
    /// （见 [`ends_sentence`]）、调用方的静音心跳 [`Self::finalize_if_idle`]；豆包只认
    /// `*SubtitleEnd`（见 [`SentenceDialect`]）。
    pub fn on_event(&mut self, event: &ServerEvent, now_ms: u64) -> Vec<Update> {
        match event {
            ServerEvent::InputTranscription(t) => self.text(Lane::Source, t, now_ms),
            ServerEvent::OutputTranscription(t) => self.text(Lane::Translation, t, now_ms),
            ServerEvent::TurnComplete | ServerEvent::GenerationComplete => {
                // 服务端新回合边界：误打断恢复作废（卡 20）。
                self.recovery = None;
                self.turn_complete()
            }
            ServerEvent::Interrupted => self.interrupted_at(now_ms),
            // 豆包 AST 2.0：一路 Start/Response/End 明确划出句边界，按 `*End` 成对定稿。
            ServerEvent::SourceStart { .. } => self.begin_utterance(),
            ServerEvent::SourceEnd { text, .. } => self.lane_end(Lane::Source, text, now_ms),
            ServerEvent::TranslationStart { .. } => Vec::new(),
            ServerEvent::TranslationEnd { text, .. } => {
                self.lane_end(Lane::Translation, text, now_ms)
            }
            ServerEvent::SessionFinished => self.turn_complete(),
            _ => Vec::new(),
        }
    }

    /// 豆包：新一句开始。上一句若因缺 `*End` 尚未定稿，先按正常回合收尾，
    /// 绝不把两句并进同一 `origin`。
    fn begin_utterance(&mut self) -> Vec<Update> {
        if self.turn.is_empty() {
            self.turn = Turn::default();
            Vec::new()
        } else {
            self.recovery = None;
            self.turn_complete()
        }
    }

    /// 豆包：一路整句结束。`*End` 的 `text` 按官方说明是**这一句的文本**，可能是完整句，
    /// 也可能（若服务端只给尾片）是增量。这里按前缀关系取并集：完整句→替换，
    /// 尾片→追加，已累计更长→保留。不能直接 `append`（短句会被重复拼接）。
    fn lane_end(&mut self, lane: Lane, text: &str, now_ms: u64) -> Vec<Update> {
        let mut out = Vec::new();
        let normalized = self.normalizer.normalize(text);
        if !normalized.is_empty() {
            self.reopen_if_recovering(now_ms);
            let origin = self.origin;
            let buf = self.turn.lane_mut(lane);
            *buf = if normalized.starts_with(buf.as_str()) {
                normalized
            } else if buf.starts_with(normalized.as_str()) {
                std::mem::take(buf)
            } else {
                let mut merged = std::mem::take(buf);
                merged.push_str(&normalized);
                merged
            };
            out.push(Update::Draft(self.draft(lane, origin)));
        }
        match lane {
            Lane::Source => self.turn.source_done = true,
            Lane::Translation => self.turn.translation_done = true,
        }
        if self.lanes_done() {
            out.extend(self.turn_complete());
        }
        out
    }

    /// 该模式到期的 `*End` 是否全部到齐。豆包 s2t 只有原文路；其余情况两路都等到才定稿。
    fn lanes_done(&self) -> bool {
        match self.dialect {
            SentenceDialect::Doubao {
                translation_lane: false,
            } => self.turn.source_done,
            _ => self.turn.source_done && self.turn.translation_done,
        }
    }

    fn text(&mut self, lane: Lane, chunk: &str, now_ms: u64) -> Vec<Update> {
        let mut out: Vec<Update> = self.append(lane, chunk, now_ms).into_iter().collect();
        // 标点判句是 Gemini 规则；豆包的 `*Response` 只是一片，带句号也不能定稿（票 25）。
        if self.dialect == SentenceDialect::Gemini && ends_sentence(chunk) {
            out.extend(self.turn_complete());
        }
        out
    }

    /// 静音心跳：`since_last_text_ms` 距最后一条转写超过 [`IDLE_FINALIZE_MS`] 时定稿；
    /// 同时推进误打断恢复窗口（超时即作废，卡 20）。由调用方定时驱动（`Session` 不持有时钟）。
    pub fn tick(&mut self, now_ms: u64, since_last_text_ms: u64) -> Vec<Update> {
        if self
            .recovery
            .as_ref()
            .is_some_and(|r| now_ms.saturating_sub(r.at_ms) > INTERRUPT_RECOVERY_MS)
        {
            self.recovery = None;
        }
        self.finalize_if_idle(since_last_text_ms)
    }

    /// 静音心跳（纯判句版本，保留给不持时钟的调用方/单测）。
    /// 只有 Gemini 方言有静音兜底；豆包方言一律空（唯一句边界是 `*End`）。
    pub fn finalize_if_idle(&mut self, since_last_text_ms: u64) -> Vec<Update> {
        if self.dialect == SentenceDialect::Gemini && since_last_text_ms >= IDLE_FINALIZE_MS {
            self.turn_complete()
        } else {
            Vec::new()
        }
    }
}

/// 前端字符串下标按 UTF-16 code unit 计（中文 BMP 与 ASCII 均为 1，emoji 为 2）。
pub fn utf16_len(s: &str) -> u32 {
    u32::try_from(s.encode_utf16().count()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只覆盖夹具里的繁→简断言，模拟平台 ICU。
    struct FakeSimplifier;
    impl TextNormalizer for FakeSimplifier {
        fn normalize(&self, text: &str) -> String {
            text.replace("這是我們", "这是我们")
        }
    }

    #[test]
    fn drafts_are_snapshots_with_monotonic_stable_len() {
        let mut a = Assembler::with_identity();
        let u1 = a.output_text("Hello", 0).unwrap();
        let u2 = a.output_text(" world", 0).unwrap();
        match (u1, u2) {
            (Update::Draft(d1), Update::Draft(d2)) => {
                assert_eq!(d1.text, "Hello");
                assert_eq!(d1.stable_len, 5);
                assert_eq!(d2.text, "Hello world");
                assert_eq!(d2.stable_len, 11);
                assert!(d2.stable_len >= d1.stable_len);
                assert_eq!(d1.origin, d2.origin);
            }
            other => panic!("应连续收到草稿，实际 {other:?}"),
        }
    }

    #[test]
    fn two_lanes_share_one_origin_per_turn_and_never_number_by_arrival() {
        let mut a = Assembler::with_identity();
        a.input_text("你好", 0);
        a.output_text("Hello", 0);
        a.input_text("，世界", 0);
        let finals = a.turn_complete();
        assert_eq!(
            finals,
            vec![
                Update::Final(Final {
                    lane: Lane::Source,
                    origin: 0,
                    text: "你好，世界".into(),
                    interrupted: false,
                }),
                Update::Final(Final {
                    lane: Lane::Translation,
                    origin: 0,
                    text: "Hello".into(),
                    interrupted: false,
                }),
            ]
        );
        assert_eq!(a.origin(), 1);

        a.output_text("Next", 0);
        let finals = a.turn_complete();
        assert_eq!(
            finals,
            vec![Update::Final(Final {
                lane: Lane::Translation,
                origin: 1,
                text: "Next".into(),
                interrupted: false,
            })]
        );
        assert_eq!(a.origin(), 2);
    }

    #[test]
    fn interrupted_finalizes_in_flight_turn_with_marker_and_reopens_within_window() {
        // 卡 20：插话时在途句「收尾而非丢弃」；已推送部分照常定稿并标 interrupted。
        let mut a = Assembler::with_identity();
        a.input_text("半句", 0);
        a.output_text("half", 0);
        let finals = a.interrupted_at(1_000);
        assert_eq!(
            finals,
            vec![
                Update::Final(Final {
                    lane: Lane::Source,
                    origin: 0,
                    text: "半句".into(),
                    interrupted: true,
                }),
                Update::Final(Final {
                    lane: Lane::Translation,
                    origin: 0,
                    text: "half".into(),
                    interrupted: true,
                }),
            ]
        );
        // 误打断：窗口内服务端续推同一句 → 接回原行（origin 复用 0，不新起一行）。
        let u = a.input_text("后半句", 1_500).unwrap();
        match u {
            Update::Draft(d) => {
                assert_eq!(d.origin, 0, "恢复窗口内必须接回原 origin");
                assert_eq!(d.text, "半句后半句");
            }
            other => panic!("应为草稿，实际 {other:?}"),
        }
        let finals = a.turn_complete();
        assert_eq!(
            finals,
            vec![
                Update::Final(Final {
                    lane: Lane::Source,
                    origin: 0,
                    text: "半句后半句".into(),
                    interrupted: false,
                }),
                Update::Final(Final {
                    lane: Lane::Translation,
                    origin: 0,
                    text: "half".into(),
                    interrupted: false,
                }),
            ]
        );
        assert_eq!(a.origin(), 1, "恢复完成后才推进 origin");
    }

    #[test]
    fn interrupt_after_recovery_window_starts_a_new_origin() {
        let mut a = Assembler::with_identity();
        a.input_text("半句", 0);
        assert!(matches!(
            a.interrupted_at(1_000).first(),
            Some(Update::Final(f)) if f.interrupted
        ));
        // 窗口外：origin 已在打断时推进到 1，续推按新句处理。
        let u = a
            .input_text("新句", 1_000 + INTERRUPT_RECOVERY_MS + 1)
            .unwrap();
        match u {
            Update::Draft(d) => {
                assert_eq!(d.origin, 1);
                assert_eq!(d.text, "新句");
            }
            other => panic!("应为草稿，实际 {other:?}"),
        }
    }

    #[test]
    fn abandon_still_cancels_instead_of_finalizing() {
        // 方案切换/停止不是「打断」：半句必须明确取消，不带进下一方案。
        let mut a = Assembler::with_identity();
        a.input_text("半句", 0);
        let cancels = a.abandon();
        assert_eq!(
            cancels,
            vec![Update::Cancel(Cancel {
                lane: Lane::Source,
                origin: 0
            })]
        );
        assert_eq!(a.origin(), 1);
    }

    #[test]
    fn empty_turn_emits_nothing_and_does_not_advance_origin() {
        let mut a = Assembler::with_identity();
        assert!(a.turn_complete().is_empty());
        assert_eq!(a.origin(), 0);
    }

    #[test]
    fn normalizer_runs_before_events_so_traditional_is_simplified() {
        let mut a = Assembler::new(Arc::new(FakeSimplifier));
        let u = a.input_text("這是我們", 0).unwrap();
        match u {
            Update::Draft(d) => {
                assert_eq!(d.text, "这是我们");
                assert_eq!(d.stable_len, 4);
            }
            other => panic!("应为草稿，实际 {other:?}"),
        }
    }

    #[test]
    fn on_event_maps_server_events() {
        let mut a = Assembler::with_identity();
        let drafts = a.on_event(&ServerEvent::InputTranscription("hi".into()), 0);
        assert!(matches!(drafts.first(), Some(Update::Draft(_))));
        let finals = a.on_event(&ServerEvent::TurnComplete, 0);
        assert!(matches!(finals.first(), Some(Update::Final(_))));
        assert!(a
            .on_event(
                &ServerEvent::Audio {
                    samples: vec![1],
                    sample_rate: 24_000
                },
                0
            )
            .is_empty());
    }

    #[test]
    fn generation_complete_is_a_turn_boundary_and_turn_complete_after_it_is_noop() {
        // 实测：translate 模式真实服务端只发 generationComplete。
        let mut a = Assembler::with_identity();
        a.input_text("hello", 0);
        a.output_text("你好", 0);
        let finals = a.on_event(&ServerEvent::GenerationComplete, 0);
        assert_eq!(finals.len(), 2);
        assert_eq!(a.origin(), 1);
        // 同一回合若服务端又补一条 turnComplete，不得再出定稿、不得跳号。
        assert!(a.on_event(&ServerEvent::TurnComplete, 0).is_empty());
        assert_eq!(a.origin(), 1);
    }

    #[test]
    fn sentence_punctuation_finalizes_without_server_turn_event() {
        // 实测：translate 模式无 turnComplete / generationComplete（见模块文档）。
        let mut a = Assembler::with_identity();
        let d = a.on_event(&ServerEvent::OutputTranscription("第一句。".into()), 0);
        assert!(matches!(d.first(), Some(Update::Draft(_))));
        assert!(
            matches!(d.last(), Some(Update::Final(_))),
            "标点收尾必须定稿"
        );
        assert_eq!(a.origin(), 1);
        assert!(a
            .on_event(&ServerEvent::OutputTranscription("第二".into()), 0)
            .iter()
            .all(|u| matches!(u, Update::Draft(_))));
        assert_eq!(a.origin(), 1, "未到句末不推进 origin");
    }

    #[test]
    fn idle_heartbeat_finalizes_unpunctuated_speech() {
        let mut a = Assembler::with_identity();
        a.input_text("没有标点的一句话", 0);
        assert!(a.finalize_if_idle(IDLE_FINALIZE_MS - 1).is_empty());
        let finals = a.finalize_if_idle(IDLE_FINALIZE_MS);
        assert_eq!(finals.len(), 1);
        assert_eq!(a.origin(), 1);
        assert!(
            a.finalize_if_idle(IDLE_FINALIZE_MS).is_empty(),
            "空回合不再出定稿"
        );
    }

    #[test]
    fn ends_sentence_matches_cjk_and_ascii_terminators_only() {
        assert!(ends_sentence("好的。"));
        assert!(ends_sentence("really? "));
        assert!(ends_sentence("done."));
        assert!(!ends_sentence("3.5"));
        assert!(!ends_sentence("逗号，"));
        assert!(!ends_sentence(""));
    }

    #[test]
    fn snapshot_transcription_replaces_instead_of_appending() {
        // 实测：live 模式的 inputTranscription 是「到目前为止的整段」。
        let mut a = Assembler::with_identity();
        a.input_text("今天我们来聊一下", 0);
        let u = a.input_text("今天我们来聊一下保险理赔", 0).unwrap();
        match u {
            Update::Draft(d) => assert_eq!(d.text, "今天我们来聊一下保险理赔"),
            other => panic!("应为草稿，实际 {other:?}"),
        }
    }

    #[test]
    fn short_prefix_matching_chunk_is_appended_not_treated_as_snapshot() {
        // 低于 SNAPSHOT_PREFIX_MIN 的前缀匹配没有判别力，按增量追加。
        let mut a = Assembler::with_identity();
        a.input_text("好", 0);
        let u = a.input_text("好的", 0).unwrap();
        match u {
            Update::Draft(d) => assert_eq!(d.text, "好好的"),
            other => panic!("应为草稿，实际 {other:?}"),
        }
    }

    #[test]
    fn debug_never_prints_transcript_text() {
        // 红线 2：Draft/Final 会进日志/诊断包，Debug 只许打长度。
        let mut a = Assembler::with_identity();
        let draft = a.input_text("张三说他下周辞职", 0).unwrap();
        let s = format!("{draft:?}");
        assert!(!s.contains("张三"), "草稿 Debug 泄漏转写文本：{s}");
        assert!(s.contains("text_chars"), "应打印字符数：{s}");
        let finals = a.turn_complete();
        let s = format!("{finals:?}");
        assert!(!s.contains("张三"), "定稿 Debug 泄漏转写文本：{s}");
    }

    #[test]
    fn utf16_len_counts_emoji_as_two() {
        assert_eq!(utf16_len("你好"), 2);
        assert_eq!(utf16_len("😀"), 2);
    }

    // ---- 豆包 AST 2.0 双路配对（票 15a；夹具自证，非协议实测）----

    fn doubao_assembler(translation_lane: bool) -> Assembler {
        Assembler::doubao(Arc::new(IdentityNormalizer), translation_lane)
    }

    fn source_start() -> ServerEvent {
        ServerEvent::SourceStart {
            start_ms: 100,
            speaker_id: Some("spk-1".into()),
            speaker_changed: true,
        }
    }

    fn source_end(text: &str) -> ServerEvent {
        ServerEvent::SourceEnd {
            text: text.into(),
            start_ms: 100,
            end_ms: 900,
            detected_language: Some("zh".into()),
        }
    }

    fn translation_start() -> ServerEvent {
        ServerEvent::TranslationStart {
            start_ms: 100,
            speaker_id: None,
            speaker_changed: false,
        }
    }

    fn translation_end(text: &str) -> ServerEvent {
        ServerEvent::TranslationEnd {
            text: text.into(),
            start_ms: 100,
            end_ms: 900,
        }
    }

    #[test]
    fn doubao_pairs_both_lane_ends_into_one_turn() {
        let mut a = doubao_assembler(true);
        assert!(a.on_event(&source_start(), 0).is_empty());
        assert!(matches!(
            a.on_event(&ServerEvent::InputTranscription("你好".into()), 0)
                .first(),
            Some(Update::Draft(_))
        ));
        // 只有原文 End：还等译文 End，不提前定稿。
        let out = a.on_event(&source_end("你好，世界。"), 0);
        assert!(out.iter().all(|u| matches!(u, Update::Draft(_))));
        assert_eq!(a.origin(), 0);
        assert!(a.on_event(&translation_start(), 0).is_empty());
        a.on_event(&ServerEvent::OutputTranscription("Hello".into()), 0);
        let finals = a.on_event(&translation_end("Hello, world."), 0);
        let finals: Vec<&Final> = finals
            .iter()
            .filter_map(|u| match u {
                Update::Final(f) => Some(f),
                _ => None,
            })
            .collect();
        assert_eq!(finals.len(), 2, "原文、译文各一条");
        assert_eq!(finals[0].text, "你好，世界。");
        assert_eq!(finals[1].text, "Hello, world.");
        assert!(finals.iter().all(|f| f.origin == 0 && !f.interrupted));
        assert_eq!(a.origin(), 1);
    }

    #[test]
    fn doubao_short_end_frame_replaces_chunks_instead_of_duplicating() {
        // 复现过的问题：buf「你好」(2 字) 低于快照阈值，若按 append 会得到「你好你好，世界。」
        let mut a = doubao_assembler(true);
        a.on_event(&source_start(), 0);
        a.on_event(&ServerEvent::InputTranscription("你好".into()), 0);
        a.on_event(&source_end("你好，世界。"), 0);
        a.on_event(&translation_start(), 0);
        let out = a.on_event(&translation_end("Hello, world."), 0);
        let source: String = out
            .iter()
            .filter_map(|u| match u {
                Update::Final(f) if f.lane == Lane::Source => Some(f.text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(source, "你好，世界。");
    }

    #[test]
    fn doubao_new_source_start_finalizes_an_unclosed_previous_sentence() {
        // 服务端若漏发上一句的 End，新句 Start 必须先把上一句按正常回合收尾，不能合并。
        let mut a = doubao_assembler(true);
        a.on_event(&source_start(), 0);
        a.on_event(&ServerEvent::InputTranscription("第一句".into()), 0);
        let out = a.on_event(&source_start(), 10);
        assert!(matches!(out.first(), Some(Update::Final(f)) if f.origin == 0));
        assert_eq!(a.origin(), 1);
        assert!(matches!(
            a.on_event(&ServerEvent::InputTranscription("第二句".into()), 20)
                .first(),
            Some(Update::Draft(_))
        ));
        // 新句落在 origin 1（另一路未到，先出草稿）。
        let out = a.on_event(&source_end("第二句。"), 20);
        assert!(matches!(out.first(), Some(Update::Draft(d)) if d.origin == 1));
        assert!(!out.iter().any(|u| matches!(u, Update::Final(_))));
    }

    #[test]
    fn doubao_dialect_never_finalizes_by_punctuation_or_idle() {
        // 票 25：豆包唯一句边界是 `*End`。`*Response` 带句号只是一片；1.5s 静音也不得兜底。
        let mut a = doubao_assembler(true);
        let out = a.on_event(&ServerEvent::InputTranscription("第一句。".into()), 0);
        assert!(out.iter().all(|u| matches!(u, Update::Draft(_))));
        assert_eq!(a.origin(), 0, "delta 带句号不得提前定稿、不得跳号");
        let out = a.on_event(&ServerEvent::InputTranscription("第二句。".into()), 10);
        assert!(out.iter().all(|u| matches!(u, Update::Draft(_))));
        assert!(a.finalize_if_idle(IDLE_FINALIZE_MS).is_empty());
        assert!(a.tick(IDLE_FINALIZE_MS, IDLE_FINALIZE_MS).is_empty());
        assert_eq!(a.origin(), 0, "静音判定也不得推进 origin");

        // 两路 End 到齐才定稿，且整句文本不再被 delta 拼重。
        a.on_event(&source_end("第一句。第二句。"), 20);
        let finals = a.on_event(&translation_end("First. Second."), 20);
        let finals: Vec<&Final> = finals
            .iter()
            .filter_map(|u| match u {
                Update::Final(f) => Some(f),
                _ => None,
            })
            .collect();
        assert_eq!(finals.len(), 2);
        assert_eq!(finals[0].text, "第一句。第二句。");
        assert_eq!(finals[0].origin, 0);
        assert_eq!(a.origin(), 1);
    }

    #[test]
    fn doubao_s2t_finalizes_when_the_only_lane_end_arrives() {
        // s2t 只有原文路；不能因为译文路永远不到而永不收尾。
        let mut a = doubao_assembler(false);
        a.on_event(&source_start(), 0);
        a.on_event(&ServerEvent::InputTranscription("你好。".into()), 0);
        let out = a.on_event(&source_end("你好。"), 0);
        let finals: Vec<&Final> = out
            .iter()
            .filter_map(|u| match u {
                Update::Final(f) => Some(f),
                _ => None,
            })
            .collect();
        assert_eq!(finals.len(), 1);
        assert_eq!(finals[0].lane, Lane::Source);
        assert_eq!(finals[0].text, "你好。");
        assert_eq!(a.origin(), 1);
    }

    #[test]
    fn doubao_s2s_missing_opposite_lane_is_not_finalized_by_idle() {
        // 票 25：缺另一路 `*End` 时不得借用 Gemini 的静音兜底；等下一句 Start / 会话结束收尾。
        let mut a = doubao_assembler(true);
        a.on_event(&source_start(), 0);
        let out = a.on_event(&source_end("只有原文。"), 0);
        assert!(out.iter().all(|u| !matches!(u, Update::Final(_))));
        assert!(a.finalize_if_idle(IDLE_FINALIZE_MS).is_empty());
        assert_eq!(a.origin(), 0, "未收到另一路 End，origin 不推进");
        // 下一句 Start 仍是防御性收尾点（服务端漏发 End 时的恢复，不是静音判句）。
        let out = a.on_event(&source_start(), 2_000);
        assert!(matches!(out.first(), Some(Update::Final(f)) if f.origin == 0));
        assert_eq!(a.origin(), 1);
    }

    #[test]
    fn doubao_session_finished_flushes_pending_sentence() {
        let mut a = doubao_assembler(true);
        a.on_event(&source_start(), 0);
        a.on_event(&ServerEvent::InputTranscription("半句".into()), 0);
        let finals = a.on_event(&ServerEvent::SessionFinished, 0);
        assert!(matches!(finals.first(), Some(Update::Final(_))));
        assert_eq!(a.origin(), 1);
    }
}
