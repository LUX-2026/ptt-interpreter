//! 日志接入（T-0037 日志保留、T-0038 诊断包采集的落地层）。
//!
//! 选型：`tracing`（spec/engineering.md「日志」已定）+ `tracing-subscriber`（官方 JSON 行格式化、registry、per-layer 过滤）。
//! 不用 `tauri-plugin-log`：它基于 `log` 门面（与 spec 的 tracing 字段/target 约定不符）、
//! 只有“单文件大小 + KeepOne/KeepAll”轮转，无法表达 `ptt_core::session::logs` 的“总量上限 + 保留天数”，
//! 也没有“事件字段白名单”这类出口。`tracing-appender` 只按时间滚动，同样表达不了。
//! 因此轮转/清理的**策略**全部复用 core 的 `LogPolicy`/`should_roll`/`plan_log_prune`（纯计算），
//! 本模块只做它们要求的最薄文件 IO。
//!
//! 隐私三道闸（见 docs/pitfalls.md 第 11 条、铁律“日志不写识别/翻译文本与密钥”）：
//! 1. **字段白名单**（[`ALLOWED_FIELDS`]）：事件带了白名单外的字段（如 `text`、`translated`、`api_key`）整条丢弃，
//!    所以“把文本当字段记进去”在运行时根本写不出来；
//! 2. **出口脱敏**：每一行落盘前过 `ptt_core::diagnostics::redact_line`（[`RedactWriter`]），兜底 `message` 里夹带的 `key=…`/`Bearer`/`sk-…`；
//! 3. **文件 0600**（经 `ptt_platform::fs_perm`，本模块无平台条件编译）。
//!
//! 约定：fields 写在格式串之前，名字取自白名单；`target` 统一 `ptt::app`（spec：`ptt::<crate>`）；
//! **绝不**把识别原文/译文/Key 放进 `message` 的格式参数里（脱敏只是启发式兜底）。

use ptt_core::diagnostics::redact_line;
use ptt_core::session::logs::{plan_log_prune, should_roll, LogFile, LogPolicy};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tracing::Metadata;
use tracing_subscriber::filter::{filter_fn, FilterExt, LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Layer;

/// 活动日志文件名；滚动后改名为 `app-<毫秒时间戳>.log`。
pub const ACTIVE_NAME: &str = "app.log";
const ROLLED_PREFIX: &str = "app-";
const LOG_SUFFIX: &str = ".log";

/// 事件允许携带的字段名（白名单）。新增字段须评估“是否可能装用户文本/密钥”，再改此处并补测试。
/// `log.*` 是 `log` 门面桥接（tauri/tao 等依赖）带的元数据字段。
pub const ALLOWED_FIELDS: &[&str] = &[
    "message",
    "session_id",
    "gen",
    // 旁听链路代际（u64，纯数值）：丢弃过期说话人标注时记录，不含文本。
    "epoch",
    "stage",
    "event",
    "action",
    "window",
    "err",
    "code",
    "count",
    // 发言采集的有界麦克风帧队列：`dropped` 是自启动以来丢弃的帧数（u64），`cap` 是队列上限（常量），均不含文本。
    "dropped",
    "cap",
    "missing",
    "extra",
    // 启动期只读（配置/库更新）原因里的 `found`：schema 版本号（u32），不装文本。
    "found",
    "queued",
    "backend",
    "model",
    // 诊断/启动日志里的包型与计划名（固定枚举 recommended/minimal/custom 等，不含用户文本）。
    "pack",
    "plan",
    "ms",
    "cut_ms",
    "kept_ms",
    "ahead_ms",
    "waited_ms",
    // 长草稿自切（卡 09）：纯数值，`chars` 是草稿字符数，`held_ms`/`at_ms` 是毫秒时刻。
    "chars",
    "held_ms",
    "at_ms",
    "utt",
    "bytes",
    "mb",
    "device",
    "state",
    // 组合计划修复日志里的槽名（固定枚举 vad/asr/...，不含用户文本）。
    "slots",
    // 组合计划日志的包名与计划名（固定枚举 recommended|minimal|custom，不含用户文本）。
    "pack",
    "plan",
    "reason",
    "kind",
    "rate",
    "label",
    "transport",
    "source",
    // 15b：云腿建连失败按方向记；值只取 `listen|speak` 固定串。
    "direction",
    // 票 16：云腿配置无效日志的供应商；值只取 Provider 枚举固定串（gemini/doubao 等），不含用户文本/密钥。
    "provider",
    "lang",
    "engine",
    // 票 75：开播门槛是否还要等第二块（bool，按引擎 RTF 判定）。
    "second_required",
    // 票 06：系统腿是否启用按应用过滤（bool，不装文本）。
    "per_app",
    // AC-03：等标注超时日志里标签是否在 200ms 窗口内产生（bool，不装文本/密钥）。
    "tag_in_window",
    "level",
    "location",
    "log.target",
    "log.module_path",
    "log.file",
    "log.line",
    // speak capture & asr_prep diagnostics (numeric-only, no text/secrets).
    "pcm_len",
    "pre_len",
    "pre_peak",
    "pre_rms",
    "raw_peak",
    "raw_rms",
    "gated_peak",
    "gated_rms",
    "frames",
    "muted_frames",
    "head_peak",
    "head_rms",
    "tail_peak",
    "tail_rms",
    "in_peak",
    "in_rms",
    "out_peak",
    "out_rms",
];

/// 事件的所有字段名都在白名单内才放行；span 元数据不过此闸（本工程不记 span 字段）。
pub fn metadata_allowed(meta: &Metadata<'_>) -> bool {
    !meta.is_event()
        || meta
            .fields()
            .iter()
            .all(|f| ALLOWED_FIELDS.contains(&f.name()))
}

/// 逐行脱敏写出：缓冲到换行再整行过 `redact_line`。JSON 行里的 `"text":"…"`/`"api_key":"…"` 等也按键名命中。
pub struct RedactWriter<W: Write> {
    inner: W,
    buf: Vec<u8>,
}

impl<W: Write> RedactWriter<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            buf: Vec::new(),
        }
    }

    /// 下层写入器（热更新日志策略用）。
    pub fn inner_mut(&mut self) -> &mut W {
        &mut self.inner
    }

    fn emit(&mut self, line: &[u8]) -> io::Result<()> {
        let redacted = redact_line(&String::from_utf8_lossy(line));
        self.inner.write_all(redacted.as_bytes())?;
        self.inner.write_all(b"\n")
    }
}

impl<W: Write> Write for RedactWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let rest = self.buf.split_off(pos + 1);
            let mut line = std::mem::replace(&mut self.buf, rest);
            line.pop(); // 去掉 '\n'
            self.emit(&line)?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<W: Write> Drop for RedactWriter<W> {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            let rest = std::mem::take(&mut self.buf);
            let _ = self.emit(&rest);
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn is_app_log(name: &str) -> bool {
    name == ACTIVE_NAME || (name.starts_with(ROLLED_PREFIX) && name.ends_with(LOG_SUFFIX))
}

/// 列出日志目录里属于本应用的日志文件（只含 `app.log` 与 `app-*.log`；别的组件日志不在此清理）。
fn list_logs(dir: &Path) -> Vec<LogFile> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if !is_app_log(&name) {
                return None;
            }
            let md = e.metadata().ok()?;
            if !md.is_file() {
                return None;
            }
            let modified_ms = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
                .unwrap_or(0);
            Some(LogFile {
                name,
                bytes: md.len(),
                modified_ms,
            })
        })
        .collect()
}

/// 按 core 策略滚动与清理的追加写文件。
pub struct RollingFile {
    dir: PathBuf,
    policy: LogPolicy,
    file: File,
    bytes: u64,
}

impl RollingFile {
    pub fn open(dir: &Path, policy: LogPolicy) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let (file, bytes) = Self::open_active(dir)?;
        let me = Self {
            dir: dir.to_path_buf(),
            policy,
            file,
            bytes,
        };
        me.prune();
        Ok(me)
    }

    /// 新建时先以 0600 创建（`fs_perm` 会截断，所以只对不存在的文件调用），再以追加方式打开。
    fn open_active(dir: &Path) -> io::Result<(File, u64)> {
        let path = dir.join(ACTIVE_NAME);
        if !path.exists() {
            ptt_platform::fs_perm::create_private_file(&path)?;
        }
        let file = OpenOptions::new().append(true).open(&path)?;
        let bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok((file, bytes))
    }

    /// 换用新的保留策略并立即按它清理一次（`privacy.log_max_mb/log_keep_days`，配置读到后才能知道）。
    pub fn set_policy(&mut self, policy: LogPolicy) {
        self.policy = policy;
        self.prune();
    }

    fn prune(&self) {
        let files = list_logs(&self.dir);
        let plan = plan_log_prune(&files, Some(ACTIVE_NAME), now_ms(), &self.policy);
        for name in plan.delete {
            // 只删 list_logs 给出的、本目录下的文件名（不含路径分隔符）；失败忽略，下次再清。
            let _ = fs::remove_file(self.dir.join(name));
        }
    }

    fn roll(&mut self) -> io::Result<()> {
        self.file.flush()?;
        let mut stamp = now_ms();
        let rolled = loop {
            let p = self.dir.join(format!("{ROLLED_PREFIX}{stamp}{LOG_SUFFIX}"));
            if !p.exists() {
                break p;
            }
            stamp += 1;
        };
        fs::rename(self.dir.join(ACTIVE_NAME), rolled)?;
        let (file, bytes) = Self::open_active(&self.dir)?;
        self.file = file;
        self.bytes = bytes;
        self.prune();
        Ok(())
    }
}

impl Write for RollingFile {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if should_roll(self.bytes, &self.policy) {
            // 滚动失败不丢日志：继续写当前文件，下次再试。
            let _ = self.roll();
        }
        let n = self.file.write(data)?;
        self.bytes = self.bytes.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// 可克隆的共享出口（`MakeWriter` 每个事件取一份）。
#[derive(Clone)]
struct Sink(Arc<Mutex<RedactWriter<RollingFile>>>);

impl Write for Sink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).flush()
    }
}

/// 持有日志出口；Drop 时把残留半行脱敏写出。放进 Tauri 状态里与进程同寿命。
pub struct LogGuard {
    _sink: Sink,
}

impl LogGuard {
    /// 配置读出后/设置里改了日志上限与保留天数时调用：新策略立即生效并清理一次（P3-v1-08-4，
    /// 日志先于配置初始化，所以启动时先用默认值，这里再换成用户的设置）。
    pub fn set_policy(&self, policy: LogPolicy) {
        self._sink
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .inner_mut()
            .set_policy(policy);
    }
}

/// 默认级别：本工程（`ptt*` target）info 起，其它依赖 warn 起；trace/debug 默认关（spec）。
fn level_filter() -> Targets {
    Targets::new()
        .with_default(LevelFilter::WARN)
        .with_target("ptt", LevelFilter::INFO)
        .with_target("ptt_app", LevelFilter::INFO)
}

/// 构造“JSON 行 → 白名单 → 级别 → 脱敏 → 滚动文件”的 layer（测试与 [`init`] 共用）。
fn build_layer<S>(sink: Sink) -> impl Layer<S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    tracing_subscriber::fmt::layer()
        .json()
        .with_ansi(false)
        .with_current_span(false)
        .with_span_list(false)
        .with_writer(move || sink.clone())
        .with_filter(level_filter().and(filter_fn(metadata_allowed)))
}

/// 初始化全局日志：写 `<dir>/app.log`，同时桥接 `log` 门面（tauri/tao 等依赖的日志）。
/// 只能成功一次；重复调用返回 `Err`（不 panic）。
pub fn init(dir: &Path, policy: LogPolicy) -> Result<LogGuard, String> {
    let file = RollingFile::open(dir, policy).map_err(|e| format!("open log file: {e}"))?;
    let sink = Sink(Arc::new(Mutex::new(RedactWriter::new(file))));
    tracing_subscriber::registry()
        .with(build_layer(sink.clone()))
        .try_init()
        .map_err(|e| format!("install subscriber: {e}"))?;
    install_panic_hook();
    Ok(LogGuard { _sink: sink })
}

/// panic 只记位置（file:line），**不记 payload**（payload 可能含任意文本）。
fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info.location().map_or_else(
            || "unknown".to_string(),
            |l| format!("{}:{}", l.file(), l.line()),
        );
        tracing::error!(target: "ptt::app", location = %loc, "panic");
        prev(info);
    }));
}

/// 读取日志目录里最近的至多 `max_lines` 行（新文件优先，行内容已在写入时脱敏），
/// 供诊断包生成 `LogStats`（core `log_stats` 会再脱敏一遍并只保留计数）。
///
/// 只取以 `\n` 结尾的完整行：正在写、尚未写完的半行留给下一次读（不把撕开的 JSON 当一行）。
pub fn read_recent_lines(dir: &Path, max_lines: usize) -> Vec<String> {
    let mut files = list_logs(dir);
    files.sort_by(|a, b| {
        b.modified_ms
            .cmp(&a.modified_ms)
            .then_with(|| b.name.cmp(&a.name))
    });
    let mut out: Vec<String> = Vec::new();
    for f in files {
        if out.len() >= max_lines {
            break;
        }
        let lines = fs::read(dir.join(&f.name))
            .map(|b| complete_lines(&b))
            .unwrap_or_default();
        let take = (max_lines - out.len()).min(lines.len());
        out.extend(lines.into_iter().rev().take(take));
    }
    out
}

/// 文本里以 `\n` 结尾的完整行（保留中间空行；末尾未写完的半行丢弃）。
fn complete_lines(bytes: &[u8]) -> Vec<String> {
    let Some(last_nl) = bytes.iter().rposition(|b| *b == b'\n') else {
        return Vec::new();
    };
    let mut parts: Vec<&[u8]> = bytes[..=last_nl].split(|b| *b == b'\n').collect();
    parts.pop(); // 末尾 `\n` 之后的空片
    parts
        .into_iter()
        .map(|l| String::from_utf8_lossy(l).into_owned())
        .collect()
}

/// 进程内单调版本号：缓存键（目录/上限变化会重建），调用方据此决定是否重算派生结果。
static TAIL_VERSION: AtomicU64 = AtomicU64::new(1);

fn next_tail_version() -> u64 {
    TAIL_VERSION.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug)]
struct TailFile {
    name: String,
    /// 已消费的字节偏移（总在完整行边界上）。
    offset: u64,
}

/// 增量 tail：记录每个日志文件已读偏移，只解析新增的完整行；文件集合变化（轮转/新建/删除）
/// 或已读文件变短时按「重建」处理。语义与 [`read_recent_lines`] 一致：至多 `max_lines` 行、
/// 新文件优先、每个文件内部新行在前。
pub(crate) struct RecentLogTail {
    dir: PathBuf,
    max_lines: usize,
    files: Vec<TailFile>,
    lines: VecDeque<String>,
    bytes_read: u64,
    lines_parsed: u64,
    version: u64,
}

impl RecentLogTail {
    /// 建缓存并做一次冷读（与既有全量读等价）。
    pub(crate) fn new(dir: &Path, max_lines: usize) -> Self {
        let mut me = Self {
            dir: dir.to_path_buf(),
            max_lines,
            files: Vec::new(),
            lines: VecDeque::new(),
            bytes_read: 0,
            lines_parsed: 0,
            version: 0,
        };
        me.refresh();
        me
    }

    /// 本次刷新实际读取的（新增）字节数（性能验收探针）。
    #[cfg(test)]
    pub(crate) fn bytes_read(&self) -> u64 {
        self.bytes_read
    }

    /// 本次刷新实际解析的新增行数（性能验收探针）。
    #[cfg(test)]
    pub(crate) fn lines_parsed(&self) -> u64 {
        self.lines_parsed
    }

    /// 行集合版本：无新增时不变（调用方可据此跳过重算）。
    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    /// 最新在前的行快照（连续存储，可直接当 `&[String]` 用）。
    pub(crate) fn snapshot(&mut self) -> &[String] {
        self.lines.make_contiguous();
        self.lines.as_slices().0
    }

    /// 增量刷新。
    pub(crate) fn refresh(&mut self) {
        self.bytes_read = 0;
        self.lines_parsed = 0;
        let mut current = list_logs(&self.dir);
        current.sort_by(|a, b| {
            b.modified_ms
                .cmp(&a.modified_ms)
                .then_with(|| b.name.cmp(&a.name))
        });
        let same_names = current.len() == self.files.len()
            && current
                .iter()
                .zip(&self.files)
                .all(|(a, b)| a.name == b.name);
        // 已读文件变短 = 被截断/重建；文件集合变化 = 轮转/新建/删除。两者都必须重建。
        let shrunk = same_names
            && current
                .iter()
                .zip(&self.files)
                .any(|(a, b)| a.bytes < b.offset);
        if !same_names || shrunk {
            self.rebuild(&current);
            return;
        }
        // 只有最新的活动文件会追加；其它文件出现新增行说明发生了未识别的轮转，按重建处理。
        let mut fresh_newest: Vec<String> = Vec::new();
        let mut grew_older = false;
        for (i, f) in current.iter().enumerate() {
            let Ok(bytes) = fs::read(self.dir.join(&f.name)) else {
                continue;
            };
            let off = usize::try_from(self.files[i].offset)
                .unwrap_or(usize::MAX)
                .min(bytes.len());
            if off >= bytes.len() {
                continue;
            }
            let fresh = complete_lines(&bytes[off..]);
            let consumed = bytes[off..]
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(0, |p| p + 1);
            self.files[i].offset = self.files[i].offset.saturating_add(consumed as u64);
            self.bytes_read += consumed as u64;
            self.lines_parsed += fresh.len() as u64;
            if i == 0 {
                fresh_newest = fresh;
            } else if !fresh.is_empty() {
                grew_older = true;
            }
        }
        if grew_older {
            self.rebuild(&current);
            return;
        }
        if !fresh_newest.is_empty() {
            // 文件内按时间先后；逐行 push_front 后，最新的在最前。
            for line in fresh_newest {
                self.lines.push_front(line);
            }
            while self.lines.len() > self.max_lines {
                self.lines.pop_back();
            }
            self.version = next_tail_version();
        }
    }

    fn rebuild(&mut self, current: &[LogFile]) {
        self.files.clear();
        self.lines.clear();
        self.bytes_read = 0;
        self.lines_parsed = 0;
        // current 新→旧；每个文件内部按时间先后，倒序 push_back 后全局即为新→旧。
        for f in current {
            let bytes = fs::read(self.dir.join(&f.name)).unwrap_or_default();
            self.bytes_read += bytes.len() as u64;
            let complete = complete_lines(&bytes);
            let consumed = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |p| p + 1);
            self.lines_parsed += complete.len() as u64;
            for line in complete.into_iter().rev() {
                self.lines.push_back(line);
            }
            self.files.push(TailFile {
                name: f.name.clone(),
                offset: consumed as u64,
            });
        }
        while self.lines.len() > self.max_lines {
            self.lines.pop_back();
        }
        self.version = next_tail_version();
    }
}

/// 一次增量读的结果（`lines` 为共享快照，无新增时直接复用，避免每 2s 克隆 5 万行）。
pub(crate) struct IncrementalLines {
    pub(crate) lines: Arc<Vec<String>>,
    pub(crate) version: u64,
}

/// 诊断页专用：同一目录共用一份进程内增量缓存。目录或上限变化时重建；
/// 无新增行的轮询不读文件、不克隆行（版本号不变）。
pub(crate) fn read_recent_lines_incremental(dir: &Path, max_lines: usize) -> IncrementalLines {
    type Cache = Option<(PathBuf, usize, RecentLogTail, Arc<Vec<String>>)>;
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let mut g = CACHE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let recreate = g
        .as_ref()
        .is_none_or(|(d, m, ..)| d != dir || *m != max_lines);
    if recreate {
        let mut tail = RecentLogTail::new(dir, max_lines);
        let snapshot = Arc::new(tail.snapshot().to_vec());
        *g = Some((dir.to_path_buf(), max_lines, tail, snapshot));
    }
    let Some((_, _, tail, snapshot)) = g.as_mut() else {
        // 不可达：上面刚初始化过；防御性返回空快照，不 panic。
        return IncrementalLines {
            lines: Arc::new(Vec::new()),
            version: 0,
        };
    };
    let before = tail.version();
    tail.refresh();
    if tail.version() != before {
        *snapshot = Arc::new(tail.snapshot().to_vec());
    }
    IncrementalLines {
        lines: Arc::clone(snapshot),
        version: tail.version(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "ptt-log-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = fs::remove_dir_all(&d);
        d
    }

    /// 在独立 subscriber 里跑 `f`，返回 `app.log` 的内容（不碰全局 subscriber，测试可并行）。
    fn capture(policy: LogPolicy, f: impl FnOnce()) -> (PathBuf, String) {
        let dir = temp_dir();
        let file = RollingFile::open(&dir, policy).expect("open");
        let sink = Sink(Arc::new(Mutex::new(RedactWriter::new(file))));
        let sub = tracing_subscriber::registry().with(build_layer(sink.clone()));
        tracing::subscriber::with_default(sub, f);
        drop(sink);
        let text = fs::read_to_string(dir.join(ACTIVE_NAME)).unwrap_or_default();
        (dir, text)
    }

    #[test]
    fn whitelisted_event_is_written_as_json_line() {
        let (_d, out) = capture(LogPolicy::default(), || {
            tracing::warn!(target: "ptt::app", action = ?"x", err = %"boom", "tray action failed");
        });
        assert_eq!(out.lines().count(), 1, "{out}");
        assert!(out.contains("\"message\":\"tray action failed\""), "{out}");
        assert!(out.contains("\"err\":\"boom\""), "{out}");
        assert!(out.contains("\"level\":\"WARN\""), "{out}");
    }

    #[test]
    fn non_whitelisted_fields_drop_the_whole_event() {
        let (_d, out) = capture(LogPolicy::default(), || {
            tracing::warn!(target: "ptt::app", text = "识别原文不该出现", "asr final");
            tracing::warn!(target: "ptt::app", translated = %"译文", "mt done");
            tracing::warn!(target: "ptt::app", api_key = "sk-abcdefghijklmnop", "cfg");
            tracing::warn!(target: "ptt::app", count = 3, "ok event");
        });
        assert!(!out.contains("识别原文"), "{out}");
        assert!(!out.contains("译文"), "{out}");
        assert!(!out.contains("sk-abc"), "{out}");
        assert_eq!(out.lines().count(), 1, "只剩白名单事件：{out}");
        assert!(out.contains("ok event"));
    }

    #[test]
    fn every_allowed_field_name_is_plain_ascii_and_not_text_like() {
        // 白名单自检：不得把文本/密钥类名字放进来（改白名单时这里会提醒）。
        for f in ALLOWED_FIELDS {
            assert!(f.is_ascii(), "{f}");
            for bad in [
                "text",
                "original",
                "translated",
                "transcript",
                "phrase",
                "key",
                "token",
                "secret",
                "password",
                "audio",
                "pcm",
            ] {
                assert_ne!(*f, bad, "白名单不得含 {bad}");
            }
        }
    }

    /// N-210：虚拟麦通路日志（设备名/状态）能落盘，且不含任何文本字段。
    #[test]
    fn route_and_passthrough_logs_are_written_with_device_names_only() {
        use crate::composition::route_log::RouteInfo;
        let r = RouteInfo {
            mic: "EDIFIER W820NB".into(),
            mic_transport: "bluetooth",
            output: "BlackHole 2ch".into(),
            output_transport: "virtual",
            blackhole_found: true,
            output_is_virtual: true,
            input_is_blackhole: false,
        };
        let (_d, out) = capture(LogPolicy::default(), || {
            crate::composition::route_log::log_route(&r);
            tracing::info!(target: "ptt::app", state = "off", reason = "config_off", "passthrough state changed");
        });
        assert!(
            out.contains("EDIFIER W820NB") && out.contains("feedback risk"),
            "{out}"
        );
        assert!(out.contains("config_off"), "{out}");
        assert!(!out.contains("\"text\""), "{out}");
    }

    #[test]
    fn message_text_goes_through_redact_line() {
        let (_d, out) = capture(LogPolicy::default(), || {
            tracing::warn!(target: "ptt::app", "request failed Authorization: Bearer abcdef123456");
            tracing::warn!(target: "ptt::app", "url https://user:hunter2@example.com/v1");
            tracing::warn!(target: "ptt::app", "got sk-abcdefghijklmnopqrstuv in message");
        });
        assert!(!out.contains("abcdef123456"), "{out}");
        assert!(!out.contains("hunter2"), "{out}");
        assert!(!out.contains("sk-abcdefghijklmnopqrstuv"), "{out}");
        assert!(out.contains("[REDACTED]"), "{out}");
        assert_eq!(out.lines().count(), 3);
    }

    #[test]
    fn default_level_hides_debug_and_foreign_info() {
        let (_d, out) = capture(LogPolicy::default(), || {
            tracing::debug!(target: "ptt::app", "debug off");
            tracing::info!(target: "tao::event_loop", "foreign info off");
            tracing::info!(target: "ptt::app", "mine on");
        });
        assert_eq!(out.lines().count(), 1, "{out}");
        assert!(out.contains("mine on"));
    }

    #[test]
    fn redact_writer_splits_lines_and_flushes_partial_on_drop() {
        let mut sink: Vec<u8> = Vec::new();
        {
            let mut w = RedactWriter::new(&mut sink);
            w.write_all(b"a token=SECRETVALUE1\nsecond ").expect("w");
            w.write_all(b"line\nthird api_key=ZZZ999").expect("w");
        }
        let s = String::from_utf8(sink).expect("utf8");
        assert!(!s.contains("SECRETVALUE1") && !s.contains("ZZZ999"), "{s}");
        assert_eq!(s.lines().count(), 3, "{s}");
        assert!(s.contains("second line"));
    }

    #[test]
    fn rolls_by_size_and_prunes_to_total_cap() {
        let dir = temp_dir();
        // 5MB 总量 → 滚动阈值 1MB；写 ~3.5MB 应产生滚动文件，总量不超 5MB。
        let policy = LogPolicy {
            max_mb: 5,
            keep_days: 7,
        };
        let mut f = RollingFile::open(&dir, policy).expect("open");
        let line = vec![b'x'; 1000];
        for _ in 0..3500 {
            f.write_all(&line).expect("w");
        }
        drop(f);
        let files = list_logs(&dir);
        assert!(files.iter().any(|l| l.name == ACTIVE_NAME));
        assert!(files.len() >= 3, "应已滚动：{files:?}");
        let total: u64 = files.iter().map(|l| l.bytes).sum();
        assert!(total <= policy.max_bytes() + policy.roll_bytes(), "{total}");

        // 再写到超总量：最旧的被清掉，活动文件保留。
        let mut f = RollingFile::open(&dir, policy).expect("reopen");
        for _ in 0..8000 {
            f.write_all(&line).expect("w");
        }
        drop(f);
        let files = list_logs(&dir);
        let total: u64 = files.iter().map(|l| l.bytes).sum();
        assert!(files.iter().any(|l| l.name == ACTIVE_NAME));
        assert!(total <= policy.max_bytes() + policy.roll_bytes(), "{total}");
    }

    #[cfg(unix)]
    #[test]
    fn log_file_is_owner_only() {
        let (d, _) = capture(LogPolicy::default(), || {
            tracing::warn!(target: "ptt::app", "x");
        });
        assert!(ptt_platform::fs_perm::is_owner_only(&d.join(ACTIVE_NAME)).expect("perm"));
    }

    #[test]
    fn read_recent_lines_feeds_log_stats() {
        let (d, _) = capture(LogPolicy::default(), || {
            tracing::warn!(target: "ptt::app", "a");
            tracing::error!(target: "ptt::app", "b");
        });
        let lines = read_recent_lines(&d, 100);
        assert_eq!(lines.len(), 2);
        let st = ptt_core::diagnostics::log_stats(&lines);
        assert_eq!((st.total_lines, st.warn, st.error), (2, 1, 1));
        assert_eq!(read_recent_lines(&d, 1).len(), 1);
    }

    // ---- P2-22：诊断页增量 tail（只读新增字节，结果与全量读一致） ----

    fn append(dir: &Path, name: &str, text: &str) {
        use std::io::Write as _;
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(name))
            .expect("open");
        f.write_all(text.as_bytes()).expect("write");
    }

    #[test]
    fn incremental_tail_reads_only_appended_bytes_and_matches_full_read() {
        let d = temp_dir();
        fs::create_dir_all(&d).expect("mkdir");
        let head = "{\"fields\":{\"message\":\"app started\"}}\n";
        let first_sample = "{\"fields\":{\"stage\":\"latency_speak_src_shown\",\"ms\":120}}\n";
        append(&d, ACTIVE_NAME, head);
        append(&d, ACTIVE_NAME, first_sample);

        let mut tail = RecentLogTail::new(&d, 50_000);
        let first_bytes = tail.bytes_read();
        let first_lines = tail.lines_parsed();
        assert_eq!(
            first_bytes,
            (head.len() + first_sample.len()) as u64,
            "首次必须读全量"
        );
        assert_eq!(first_lines, 2);
        assert_eq!(tail.snapshot(), read_recent_lines(&d, 50_000));

        // 无新增：第二次轮询 0 字节、0 行，且结果与全量读一致。
        tail.refresh();
        assert_eq!(tail.bytes_read(), 0, "无新增时不得再读文件");
        assert_eq!(tail.lines_parsed(), 0);
        assert_eq!(tail.snapshot(), read_recent_lines(&d, 50_000));

        // 追加两行（含尚未写完的半个行）：只读新增的完整行。
        let added =
            "{\"fields\":{\"stage\":\"latency_speak_translated_draft_first\",\"ms\":200}}\n\
                     {\"fields\":{\"stage\":\"latency_speak_vmic_first_write\",\"ms\":260}}\n";
        append(&d, ACTIVE_NAME, added);
        let partial = "{\"fields\":{\"stage\":\"latency_speak_src_shown\"";
        append(&d, ACTIVE_NAME, partial);
        tail.refresh();
        assert_eq!(tail.bytes_read(), added.len() as u64, "只读新增的完整行");
        assert_eq!(tail.lines_parsed(), 2);
        assert_eq!(
            tail.snapshot(),
            read_recent_lines(&d, 50_000),
            "半行未写完前，增量结果与全量读（同样只取完整行）一致"
        );

        // 半行补全：下一次从上次的完整行边界读起（半行会被重读一次），再交给解析。
        let rest = ",\"ms\":300}}\n";
        append(&d, ACTIVE_NAME, rest);
        tail.refresh();
        assert_eq!(tail.bytes_read(), (partial.len() + rest.len()) as u64);
        assert_eq!(tail.lines_parsed(), 1);
        assert_eq!(tail.snapshot(), read_recent_lines(&d, 50_000));

        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn incremental_tail_rebuilds_after_rotation() {
        let d = temp_dir();
        fs::create_dir_all(&d).expect("mkdir");
        append(
            &d,
            ACTIVE_NAME,
            "{\"fields\":{\"message\":\"app started\"}}\n",
        );
        let mut tail = RecentLogTail::new(&d, 100);
        assert_eq!(tail.snapshot(), read_recent_lines(&d, 100));

        // 轮转：旧文件改名，新建活动文件；增量器必须按新文件集合重建，不能沿用偏移。
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::rename(d.join(ACTIVE_NAME), d.join("app-1700000000000.log")).expect("rename");
        append(
            &d,
            ACTIVE_NAME,
            "{\"fields\":{\"stage\":\"latency_speak_src_shown\",\"ms\":90}}\n",
        );
        tail.refresh();
        assert_eq!(
            tail.snapshot(),
            read_recent_lines(&d, 100),
            "轮转后结果与全量读一致（新文件在前）"
        );
        assert_eq!(
            tail.snapshot().first().map(String::as_str),
            Some("{\"fields\":{\"stage\":\"latency_speak_src_shown\",\"ms\":90}}"),
            "轮转后新文件的行必须排在最前面"
        );

        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn incremental_tail_trims_to_max_lines_newest_first() {
        let d = temp_dir();
        fs::create_dir_all(&d).expect("mkdir");
        let mut text = String::new();
        for i in 0..10 {
            text.push_str(&format!("{{\"fields\":{{\"event\":\"e{i}\"}}}}\n"));
        }
        append(&d, ACTIVE_NAME, &text);
        let mut tail = RecentLogTail::new(&d, 4);
        assert_eq!(tail.snapshot(), read_recent_lines(&d, 4));
        assert_eq!(tail.snapshot().len(), 4);
        assert!(tail.snapshot()[0].contains("\"e9\""), "最新在前");
        append(&d, ACTIVE_NAME, "{\"fields\":{\"event\":\"e10\"}}\n");
        tail.refresh();
        assert_eq!(tail.snapshot(), read_recent_lines(&d, 4));
        assert!(tail.snapshot()[0].contains("\"e10\""));
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = fs::remove_dir_all(d);
    }

    // ---- 源码扫描（lint 风格）：守住“字段名取自白名单、不裸用 println/eprintln” ----

    fn src_files() -> Vec<(PathBuf, String)> {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
            let Ok(rd) = fs::read_dir(dir) else { return };
            for e in rd.filter_map(Result::ok) {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    if let Ok(s) = fs::read_to_string(&p) {
                        out.push((p, s));
                    }
                }
            }
        }
        let mut v = Vec::new();
        walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut v);
        v
    }

    /// 去掉本文件测试之外的代码里不关心的部分：只取 `tracing::<level>!(` 到配对 `)` 之间的文本。
    fn macro_calls(src: &str) -> Vec<String> {
        let mut out = Vec::new();
        for lvl in ["error", "warn", "info", "debug", "trace"] {
            let pat = format!("tracing::{lvl}!(");
            let mut from = 0;
            while let Some(i) = src[from..].find(&pat) {
                let start = from + i + pat.len();
                let mut depth = 1;
                let mut in_str = false;
                let mut prev = ' ';
                let mut end = start;
                for (off, c) in src[start..].char_indices() {
                    if in_str {
                        if c == '"' && prev != '\\' {
                            in_str = false;
                        }
                    } else {
                        match c {
                            '"' => in_str = true,
                            '(' => depth += 1,
                            ')' => {
                                depth -= 1;
                                if depth == 0 {
                                    end = start + off;
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    prev = c;
                }
                out.push(src[start..end].to_string());
                from = start;
            }
        }
        out
    }

    /// 取出宏调用里“格式串之前”的字段名（`name = v` / `name = %v` / `%name` / `?name` / `name`），跳过 `target:`。
    fn field_names(call: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut depth = 0i32;
        let mut cur = String::new();
        let mut parts = Vec::new();
        let mut in_str = false;
        let mut prev = ' ';
        for c in call.chars() {
            if in_str {
                cur.push(c);
                if c == '"' && prev != '\\' {
                    in_str = false;
                }
            } else {
                match c {
                    '"' => {
                        in_str = true;
                        cur.push(c);
                    }
                    '(' | '[' | '{' => {
                        depth += 1;
                        cur.push(c);
                    }
                    ')' | ']' | '}' => {
                        depth -= 1;
                        cur.push(c);
                    }
                    ',' if depth == 0 => parts.push(std::mem::take(&mut cur)),
                    _ => cur.push(c),
                }
            }
            prev = c;
        }
        parts.push(cur);
        for p in parts {
            let p = p.trim();
            if p.starts_with('"') {
                break; // 格式串开始：其后是格式参数，不再是字段
            }
            if p.is_empty() || p.starts_with("target:") || p.starts_with("parent:") {
                continue;
            }
            let head = p.split('=').next().unwrap_or(p);
            let name = head.trim().trim_start_matches(['%', '?']).trim();
            names.push(name.to_string());
        }
        names
    }

    #[test]
    fn source_tracing_macros_only_use_whitelisted_fields() {
        let mut checked = 0;
        for (path, src) in src_files() {
            // 本文件的测试里故意写了越界字段；扫描其余源码。
            if path.ends_with("logging.rs") {
                continue;
            }
            for call in macro_calls(&src) {
                checked += 1;
                for n in field_names(&call) {
                    assert!(
                        ALLOWED_FIELDS.contains(&n.as_str()),
                        "{}：日志字段 `{n}` 不在白名单（logging::ALLOWED_FIELDS）。调用：{call}",
                        path.display()
                    );
                }
            }
        }
        assert!(checked >= 5, "应扫到 lib.rs 里的日志调用，实际 {checked}");
    }

    #[test]
    fn translate_test_source_field_is_whitelisted() {
        // `translate_test` 日志的 `source` 只取 "wizard"/"selftest" 两个固定串；不在白名单则整条日志被丢。
        assert!(ALLOWED_FIELDS.contains(&"source"));
    }

    #[test]
    fn tts_underrun_diagnostic_fields_are_whitelisted() {
        // `tts_underrun` 的 `ahead_ms`/`waited_ms` 是 u64 毫秒（不装文本/密钥）；不在白名单则整条日志被丢，e2e 统计恒 0。
        assert!(ALLOWED_FIELDS.contains(&"ahead_ms"));
        assert!(ALLOWED_FIELDS.contains(&"waited_ms"));
    }

    #[test]
    fn diar_prompt_wait_field_is_whitelisted() {
        // AC-03：`diar_prompt_wait_timeout` 的 `tag_in_window` 是 bool（不装文本/密钥）；
        // 不在白名单则整条日志被丢，慢机器上的窗口判定无从排查。
        assert!(ALLOWED_FIELDS.contains(&"tag_in_window"));
    }

    #[test]
    fn tts_engine_fields_are_whitelisted() {
        // N-1156：`tts_engine` 的 `lang`/`engine` 只装语言码与引擎 token（melo/vctk/kokoro/system），
        // 不含识别/翻译文本；不在白名单则整条日志被丢，报告读不到实际出声来源。
        assert!(ALLOWED_FIELDS.contains(&"lang"));
        assert!(ALLOWED_FIELDS.contains(&"engine"));
    }

    #[test]
    fn scanner_catches_bad_field_names() {
        assert_eq!(
            field_names(r#"target: "ptt::app", text = %t, ?action, "m {}", x"#),
            vec!["text".to_string(), "action".to_string()]
        );
    }

    #[test]
    fn no_raw_println_in_app_code_except_documented() {
        // 日志未初始化前无处可写的启动失败（main.rs）与 gen-bindings CLI 允许 eprintln；
        // lib.rs 只允许“日志初始化失败”（互斥两个分支）。
        for (path, src) in src_files() {
            let rel = path.to_string_lossy().replace('\\', "/");
            if rel.ends_with("/main.rs") || rel.ends_with("/bin/gen_bindings.rs") {
                continue;
            }
            let prod = src.split("#[cfg(test)]").next().unwrap_or(&src);
            let n = prod.matches("println!(").count();
            if rel.ends_with("/lib.rs") {
                assert!(n <= 2, "lib.rs 只允许日志初始化失败的 2 处 eprintln（目录取不到/初始化失败），实际 {n}");
            } else {
                assert_eq!(n, 0, "{rel} 含 println!/eprintln!，请改用 tracing 宏");
            }
        }
    }
}
