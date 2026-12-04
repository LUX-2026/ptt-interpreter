//! 阈值与配置。**全部为初值，需用真实会议转写标定**（TASKS T-0030）。
//! 默认值与 spec/config.schema.json 的 `llm.tasks.minutes` / `minutes.*` / `background.*` 一致。

pub const INTERVAL_MIN_DEFAULT: u32 = 5;
pub const INTERVAL_MIN_LOW: u32 = 3;
pub const INTERVAL_MIN_HIGH: u32 = 15;
/// 超过会话 token 上限后的降频间隔（分钟）。
pub const THROTTLED_INTERVAL_MIN: u32 = 15;
pub const MIN_NEW_CHARS: usize = 300;
pub const EARLY_SILENCE_S: u64 = 20;
pub const EARLY_MIN_CHARS: usize = 150;
pub const SESSION_TOKEN_CAP: u64 = 200_000;
pub const LANG_MISMATCH_N: u32 = 3;
pub const FREEZE_AFTER: u32 = 3;
pub const SIM_THRESHOLD: f64 = 0.6;
pub const BG_FIXED_MAX_CHARS: usize = 80;
pub const BG_AUTO_MAX_CHARS: usize = 220;
pub const BG_TOTAL_MAX_CHARS: usize = 300;
pub const BG_VERSIONS_KEEP: usize = 3;

/// 失败退避（功能设计 §15）：30 秒起翻倍、15 分钟封顶、最多 8 次。
pub const RETRY_BASE_MS: u64 = 30_000;
pub const RETRY_CAP_MS: u64 = 15 * 60_000;
pub const RETRY_MAX: u32 = 8;
/// 解析失败在同一轮内重试次数（ADR-0009：重试 1 次）。
pub const PARSE_RETRIES: u32 = 1;

// ---- 以下为本卡新增初值（spec 未给数值，见方案对照清单“新增”）----
/// 单轮送入模型的新增转写字数上限，超出的留到下一轮（游标只推进到已送入的最后一句）。
pub const MAX_INPUT_CHARS: usize = 12_000;
/// 单条纪要文本字数上限。
pub const ITEM_MAX_CHARS: usize = 200;
/// 背景自动段更新与旧版的最低 3-gram 相似度（低于视为整段重写，保留旧版）。
pub const BG_MIN_SIMILARITY: f64 = 0.1;
/// 纪要/背景请求的输出 token 上限。
pub const OUTPUT_MAX_TOKENS: u32 = 1024;
/// 单条条目关联的出处转写 id 上限（保留最近的）。
pub const SRC_IDS_MAX: usize = 50;
/// 纪要术语（票 18）：单条原词写法上限、单轮新增上限、会话累计上限。
/// 累计上限与 `ptt_translate::prompt::DOC_TERMS_MAX`（30）一致，注入侧不再另扩。
pub const TERM_MAX_CHARS: usize = 40;
pub const TERMS_PER_ROUND_MAX: usize = 10;
pub const TERMS_MAX: usize = 30;
/// 背景维护提示里最多带入的条目数（取最近的）。
pub const BG_PROMPT_MAX_ITEMS: usize = 40;
/// 纪要长度指导分档（借鉴 hyprnote `summary-length.ts`）：≤短档 → 1–3 条/240 字；
/// ≤中档 → 3–6 条/600 字；更长 → 5–10 条/1200 字。
pub const LEN_SHORT_CHARS: usize = 600;
pub const LEN_LONG_CHARS: usize = 2_000;

/// 按本轮新增转写字符数给出“条数区间 + 总字数上限 + 禁止注水”的提示句。
pub fn length_guidance(transcript_chars: usize) -> String {
    let (lo, hi, cap) = if transcript_chars <= LEN_SHORT_CHARS {
        (1, 3, 240)
    } else if transcript_chars <= LEN_LONG_CHARS {
        (3, 6, 600)
    } else {
        (5, 10, 1200)
    };
    format!(
        "本轮新增转写约 {transcript_chars} 字：纪要条目建议 {lo}-{hi} 条、总字数不超过 {cap} 字；\
短会短写、长会按信息密度展开，不得用套话、空行或重复内容注水。"
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct MinutesConfig {
    pub enabled: bool,
    pub interval_min: u32,
    pub min_new_chars: usize,
    pub early_silence_s: u64,
    pub early_min_chars: usize,
    pub session_token_cap: u64,
    pub lang_mismatch_n: u32,
    pub freeze_after: u32,
    pub sim_threshold: f64,
    /// 纪要输出语言代码（调用方把 `follow_subtitle` 解析为字幕目标语言）。
    pub lang: String,
    /// 为真时按输入内容自动判主导语种（N-1118），判不出回退 `lang`；
    /// 为假时 `lang` 是用户显式设定，永不自动改写。对应 `llm.tasks.minutes.lang == follow_subtitle`。
    pub lang_auto: bool,
    pub bg_enabled: bool,
    /// 固定自动段（`llm.tasks.background.pinned`）：为真时模型产出的自动段不再改写（对应 `Background::pinned`）。
    pub bg_pinned: bool,
    pub bg_fixed_max: usize,
    pub bg_auto_max: usize,
    pub bg_total_max: usize,
    pub bg_versions_keep: usize,
}

impl Default for MinutesConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_min: INTERVAL_MIN_DEFAULT,
            min_new_chars: MIN_NEW_CHARS,
            early_silence_s: EARLY_SILENCE_S,
            early_min_chars: EARLY_MIN_CHARS,
            session_token_cap: SESSION_TOKEN_CAP,
            lang_mismatch_n: LANG_MISMATCH_N,
            freeze_after: FREEZE_AFTER,
            sim_threshold: SIM_THRESHOLD,
            lang: "zh".to_string(),
            lang_auto: true,
            bg_enabled: true,
            bg_pinned: false,
            bg_fixed_max: BG_FIXED_MAX_CHARS,
            bg_auto_max: BG_AUTO_MAX_CHARS,
            bg_total_max: BG_TOTAL_MAX_CHARS,
            bg_versions_keep: BG_VERSIONS_KEEP,
        }
    }
}

impl MinutesConfig {
    /// 钳制到 schema 范围。
    pub fn normalized(mut self) -> Self {
        self.interval_min = self.interval_min.clamp(INTERVAL_MIN_LOW, INTERVAL_MIN_HIGH);
        self.min_new_chars = self.min_new_chars.clamp(50, 2000);
        self.early_silence_s = self.early_silence_s.clamp(5, 120);
        self.early_min_chars = self.early_min_chars.clamp(30, 1000);
        self.session_token_cap = self.session_token_cap.clamp(20_000, 2_000_000);
        self.lang_mismatch_n = self.lang_mismatch_n.clamp(2, 10);
        self.freeze_after = self.freeze_after.clamp(1, 10);
        self.sim_threshold = if self.sim_threshold.is_finite() {
            self.sim_threshold.clamp(0.3, 0.95)
        } else {
            SIM_THRESHOLD
        };
        self.bg_versions_keep = self.bg_versions_keep.clamp(1, 10);
        self
    }
}
