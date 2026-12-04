//! 与 spec/db.sql 对应的行类型。时间一律 UTC unix 毫秒。

macro_rules! str_enum {
    ($(#[$m:meta])* $name:ident { $($v:ident = $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($v),+ }
        impl $name {
            pub fn as_str(self) -> &'static str { match self { $(Self::$v => $s),+ } }
            pub fn parse(s: &str) -> Option<Self> { match s { $($s => Some(Self::$v),)+ _ => None } }
        }
    };
}

str_enum!(Tier { A = "A", B = "B", C = "C" });
str_enum!(SessionStatus { Running = "running", Ended = "ended", Interrupted = "interrupted" });
str_enum!(ChainKind { Listen = "listen", Speak = "speak" });
str_enum!(Stage { Done = "done", Pending = "pending", Failed = "failed" });
str_enum!(TtsStatus { None = "none", Played = "played", Skipped = "skipped", Expired = "expired", Replayed = "replayed" });
str_enum!(EditField { Raw = "raw", Translated = "translated" });
str_enum!(UsageTask { Translate = "translate", Minutes = "minutes", Background = "background", Backtranslate = "backtranslate" });
str_enum!(ItemKind { Decision = "decision", Todo = "todo", Point = "point", Question = "question" });
str_enum!(ItemState { Open = "open", Closed = "closed", Frozen = "frozen" });
str_enum!(BgSource { User = "user", Minutes = "minutes", Reset = "reset" });
str_enum!(SessionSource { Record = "record", Summary = "summary" });
// 非用户主动的会话结束原因（票 72）。只采集能确证的一类：电脑休眠自动停记录。
// `None`（未写）= 用户主动停止、退出或其它未知原因；不从结束时间反推。
str_enum!(EndReason { Sleep = "sleep" });
str_enum!(GlossaryDirection { Peer = "peer", Mine = "mine", Both = "both" });
str_enum!(UtteranceScheme { Local = "local", Cloud = "cloud" });

/// 落库时的方案标注（票 17）：这一句由哪条腿产出。`provider`/`mode` 只在 `scheme=cloud` 时有值。
/// 只记事实，不记评价；旧数据（未写该字段）按 [`SourceTag::local`] 解释。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceTag {
    pub scheme: UtteranceScheme,
    pub provider: Option<String>,
    pub mode: Option<String>,
}

impl SourceTag {
    pub fn local() -> Self {
        Self {
            scheme: UtteranceScheme::Local,
            provider: None,
            mode: None,
        }
    }

    pub fn cloud(provider: impl Into<String>, mode: Option<String>) -> Self {
        Self {
            scheme: UtteranceScheme::Cloud,
            provider: Some(provider.into()),
            mode,
        }
    }
}

#[allow(clippy::derivable_impls)] // str_enum! 宏不支持变体属性，手写等价于 #[default] Local
impl Default for UtteranceScheme {
    fn default() -> Self {
        Self::Local
    }
}

/// 一场会话里按方案统计的句数（列表过滤与详情统计；含取消句）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SchemeCounts {
    pub local: u32,
    pub cloud: u32,
}

impl SchemeCounts {
    pub fn total(self) -> u32 {
        self.local.saturating_add(self.cloud)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewSession {
    pub started_at: i64,
    pub preset: String,
    pub tier: Tier,
    pub peer_lang: String,
    pub my_lang: String,
    pub title: Option<String>,
    pub no_save: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub id: i64,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub preset: String,
    pub tier: Tier,
    pub peer_lang: String,
    pub my_lang: String,
    pub title: Option<String>,
    pub heartbeat_at: Option<i64>,
    pub status: SessionStatus,
    pub no_save: bool,
    /// 记录来源：`record` = 用户显式开始记录；`summary` = 只为保存及时总结条目而自动建的「总结」记录（WB-2）。
    pub source: SessionSource,
    /// 非用户主动的结束原因（v11，票 72）：`Some(Sleep)` = 电脑休眠时自动停记录；`None` = 用户停止 / 其它未知。
    pub end_reason: Option<EndReason>,
    /// v13（N-701）：异常中断区间起点（最后心跳，缺则开始时间）。只在 `status=interrupted` 时有值。
    pub abnormal_from: Option<i64>,
    /// v13（N-701）：判定中断的当下。旧库升级来的中断会话没有恢复时刻，留 `None`，不编造。
    pub abnormal_to: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Speaker {
    pub id: i64,
    pub session_id: i64,
    pub label: String,
    pub display_name: Option<String>,
    /// 显示名来源（v12）：`user` = 用户改名，`profile` = 声纹匹配，`None` = 本场自动称呼。
    pub name_source: Option<String>,
    pub merged_into: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewUtterance {
    pub session_id: i64,
    pub chain: ChainKind,
    pub speaker_id: Option<i64>,
    pub raw: String,
    pub translated: Option<String>,
    pub ts: i64,
    /// None 时由 store 分配（会话内 max+1，单调）。
    pub seq: Option<i64>,
    pub asr_status: Stage,
    pub tr_status: Stage,
    pub audio_path: Option<String>,
    /// v9（票 17）：这一句由哪条腿产出；缺省 = 本地（旧调用点零改动）。
    pub source: SourceTag,
    /// v13（N-701）：发言链路发送失败（如虚拟麦克风写入失败）。缺省 false，旧调用点零改动。
    pub send_failed: bool,
}

impl NewUtterance {
    pub fn new(session_id: i64, chain: ChainKind, raw: &str, ts: i64) -> Self {
        Self {
            session_id,
            chain,
            speaker_id: None,
            raw: raw.to_string(),
            translated: None,
            ts,
            seq: None,
            asr_status: Stage::Done,
            tr_status: Stage::Done,
            audio_path: None,
            source: SourceTag::local(),
            send_failed: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Utterance {
    pub id: i64,
    pub session_id: i64,
    pub chain: ChainKind,
    pub speaker_id: Option<i64>,
    pub raw: String,
    pub translated: Option<String>,
    pub edited: bool,
    pub in_context: bool,
    pub sent: bool,
    pub cancelled: bool,
    /// 撤回窗口内撤回（同时 `cancelled=true`）；`cancelled && !undone` = 取消/丢弃（G19）。
    pub undone: bool,
    pub ts: i64,
    pub asr_ms: Option<i64>,
    pub translate_ms: Option<i64>,
    pub tts_ms: Option<i64>,
    pub seq: Option<i64>,
    pub backend: Option<String>,
    pub model: Option<String>,
    pub asr_status: Stage,
    pub tr_status: Stage,
    pub tts_status: TtsStatus,
    pub audio_path: Option<String>,
    /// v9（票 17）：这一句由哪条腿产出；旧行按 `local` 读出。
    pub scheme: UtteranceScheme,
    pub provider: Option<String>,
    pub mode: Option<String>,
    /// v13（N-701）：发言链路发送失败；旧行读作 false。
    pub send_failed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    pub id: i64,
    pub utterance_id: i64,
    pub field: EditField,
    pub old_value: String,
    pub new_value: String,
    pub ts: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub id: i64,
    pub session_id: Option<i64>,
    pub ts: i64,
    pub task: UsageTask,
    pub backend: String,
    pub in_tokens: i64,
    pub out_tokens: i64,
}

/// 云端方案用量（v9，票 17）：按供应商口径的**真实计数**（豆包音频时长 / Gemini token）。
/// 与 [`Usage`]（翻译任务 token 记账）分开；只显示不拦截（用户裁定 N-1237）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudUsage {
    pub id: i64,
    pub session_id: Option<i64>,
    pub ts: i64,
    pub provider: String,
    pub mode: Option<String>,
    pub audio_ms: i64,
    pub in_tokens: i64,
    pub out_tokens: i64,
}

/// 追加一条云端用量（未分配 id）。计数为供应商口径的真实增量，不接受负数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCloudUsage {
    pub session_id: Option<i64>,
    pub ts: i64,
    pub provider: String,
    pub mode: Option<String>,
    pub audio_ms: i64,
    pub in_tokens: i64,
    pub out_tokens: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Minutes {
    pub id: i64,
    pub session_id: i64,
    /// 已处理到的 utterance id；解析失败不前进。
    pub cursor_utt_id: i64,
    /// JSON 文本。
    pub topics: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewItem {
    pub kind: ItemKind,
    pub text: String,
    pub src_utt_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MinutesItem {
    pub id: i64,
    pub minutes_id: i64,
    pub kind: ItemKind,
    pub text: String,
    pub state: ItemState,
    pub last_ref_round: i64,
    pub src_utt_ids: Vec<i64>,
    /// 用户置顶。
    pub pinned: bool,
    /// 用户改过文本：引擎后续轮次不再覆盖。
    pub user_edited: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundVersion {
    pub id: i64,
    pub session_id: i64,
    pub fixed_text: String,
    pub auto_text: String,
    pub source: BgSource,
    pub ts: i64,
}

/// 引擎同步纪要条目时写入的字段（不含 `pinned`/`user_edited`：这两项只由用户操作改）。
#[derive(Debug, Clone, PartialEq)]
pub struct ItemWrite {
    pub kind: ItemKind,
    pub text: String,
    pub state: ItemState,
    pub last_ref_round: i64,
    pub src_utt_ids: Vec<i64>,
}

/// 一条术语词（票 21 / N-1252）：词 + 目标译名 + 「常被听成」+ 逐词开关。
/// `target` 空串 = 缺译名（投递阶段判无效，该行不会发送）；不能把空串当成合法翻译。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlossaryWord {
    pub word: String,
    pub target: String,
    pub misheard: Vec<String>,
    pub enabled: bool,
}

impl GlossaryWord {
    /// 新词的缺省：无译名、无误听、启用。
    pub fn new(word: impl Into<String>) -> Self {
        Self {
            word: word.into(),
            target: String::new(),
            misheard: Vec::new(),
            enabled: true,
        }
    }
}

/// 一张术语表（票 33）：命名分组 + 方向 + 整表开关 + 词条。
/// `direction` 决定它作用于「对方说」/「我说」/两边；`enabled` 是整表开关（可同时启用多张）。
/// 词条按加入顺序返回；同表同词去重。表名 1–20 字且不重名，最多 12 张表，每表最多 200 条。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlossaryTable {
    pub id: String,
    pub name: String,
    pub direction: GlossaryDirection,
    pub enabled: bool,
    pub words: Vec<GlossaryWord>,
}

/// 术语表的边界（与 `spec/ipc/04-settings-subpages.md` 一致）。
pub const GLOSSARY_NAME_MAX_CHARS: usize = 20;
pub const GLOSSARY_WORD_MAX_CHARS: usize = 40;
pub const GLOSSARY_WORDS_PER_TABLE_MAX: usize = 200;
pub const GLOSSARY_TABLES_MAX: usize = 12;

/// 历史全文检索命中的一句。
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub utterance_id: i64,
    pub session_id: i64,
    pub ts: i64,
    pub raw: String,
    pub translated: Option<String>,
}

/// 一篇会后总结里的一段与它的出处（v7）。`src_utt_ids` 是该段引用到的库内句 id（可为空）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionSummaryEntry {
    pub text: String,
    pub src_utt_ids: Vec<i64>,
}

/// 一场的会后总结（D1）：与会中及时总结（minutes/minutes_items）并存。
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSummaryText {
    pub session_id: i64,
    pub text: String,
    pub provider: String,
    pub prompt: String,
    pub updated_at: i64,
    /// 段落与出处（v7）；旧行/未生成出处时为空。
    pub entries: Vec<SessionSummaryEntry>,
}

/// 历史全文检索命中的一篇会后总结。
#[derive(Debug, Clone, PartialEq)]
pub struct SummarySearchHit {
    pub session_id: i64,
    pub text: String,
    pub updated_at: i64,
}

/// 一条说话人回填撤销日志（v14 / bl-09）。
///
/// `payload` 是 app 层序列化后的反操作，store 只按 `id` 存取、不解释内容；`id` 就是回执里的 `op_id`。
/// 跨重启保留，`id` 只增不复用（SQLite 用 `AUTOINCREMENT`，内存实现单独计数）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackfillOp {
    pub id: i64,
    pub session_id: i64,
    pub payload: String,
}
