//! 设置→「下载与连接」与「卸载与清理」的后端命令（F1）：`models_status`、`models_verify`、`models_repair`、
//! `uninstall_plan`、`uninstall_run`。契约见 spec/ipc.md「设置子页」。
//!
//! 取舍（已登记，见 git 历史与 spec）：
//! - 模型供给（C6，波 5 P1）：必需模型首启备齐、可选模型按需拉取，全部经 `composition::models_svc::ModelSupply`
//!   （已有且校验通过→跳过；完整包→复制；否则按镜像下载）。本文件的 `models_download`/`models_cancel`/`models_repair`
//!   只做校验与薄转发，进度走 `download_progress` 事件。
//! - 安装状态按**实际文件**判断（单文件看文件在不在、压缩包型看解压目录非空），不依赖 `ModelStore` 的 `.installed`
//!   标记：随包/`fetch-models.sh` 放进去的模型没有标记，用标记判断会把全部模型误报成“缺失”。
//! - `models_verify` 只对单文件模型重算 sha256；压缩包型模型解压后无法复核，改为**轻量内容粗检**
//!   （关键文件非空 / ONNX 头 / 目录整体大小下限），不逐字节哈希 GB 级模型。**校验不删文件**。
//! - `uninstall_run` 的数据清除复用 `run_erase` 同一条路径（`ipc_settings::do_erase`）；不删应用本体；
//!   驱动需要管理员权限，这里不静默删除，只给手动步骤。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ptt_core::privacy::{self, CONFIRM_WORD};
use ptt_core::Config;
use ptt_models::manifest::{is_hf_directory, Manifest, ModelEntry, Purpose, Slot};
use ptt_models::plan::{build_plan as build_model_plan, member_ids, model_supported};
use ptt_models::roots::{ModelRoots, Pack};
use ptt_models::verify::sha256_file;
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Manager, State};

use crate::composition::models_svc::{
    human_bytes, safe_artifact_name, FailKind, JobSnap, LeftoverDeleteError, ModelSupply, Notify,
    Source,
};
use crate::composition::plan_svc::{self, EffectivePlan, PlanKind};
use crate::composition::privacy_svc::{AUDIO_DIR, SESSION_DB_FILE};
use crate::ipc::{AppErrorDto, AppState, Res};

pub(crate) const MANIFEST_JSON: &str = include_str!("../../../../spec/models-manifest.json");

// 不能缺的模型由计划里的 `purpose=vad/asr` 决定（spec §5.1），这里不再写死 id。
// ───────────── 模型状态 ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ModelStatusDto {
    Ready,
    Missing,
    Corrupt,
}

/// 模型从哪来：已在数据目录 / 随包资源里有（复制即可）/ 需要下载。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ModelSourceDto {
    Installed,
    Bundled,
    Download,
}

/// 模型的用途归因（V4 / U-20）：设备状态「模型」行缺项时按它显示 识别 / 合成 / 标点 / 说话人。
/// 与清单里给人看的 `role` 长描述（`spec/models-manifest.json`）无关；这是给前端映射的机器码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ModelRoleDto {
    Asr,
    Tts,
    Punct,
    Speaker,
    Other,
}

impl ModelRoleDto {
    /// 模型 id → 组件归因。未登记的模型归 `other`（前端不猜组件名）。
    pub(crate) fn of_id(id: &str) -> Self {
        match id {
            "vad" | "asr" | "asr_stream" => Self::Asr,
            "tts_melo" | "tts_vctk" | "tts_fixed" => Self::Tts,
            "punct" => Self::Punct,
            "spk_embed" => Self::Speaker,
            _ => Self::Other,
        }
    }
}

/// 失败信息（白话）。`kind`：`download` | `hash` | `disk_full`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct ModelFailureDto {
    pub kind: String,
    /// 磁盘不足时还差多少字节。
    pub short_bytes: Option<f64>,
    /// 白话：出了什么事 + 下一步。
    pub message: String,
}

/// 备齐任务的当前状态。`state`：`queued` | `copying` | `running` | `verifying` | `failed` | `cancelled`（成功后任务记录消失）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct ModelJobDto {
    pub state: String,
    pub done_bytes: f64,
    pub total_bytes: f64,
    /// 当前镜像白话名；复制或尚未开始为空。
    pub mirror: Option<String>,
    pub failure: Option<ModelFailureDto>,
}

/// `models_status` 的一行。`size_bytes` 来自清单（f64：前端 number，模型体积远小于 2^53）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct ModelRowDto {
    pub id: String,
    /// 界面白话名（不展示原始 id/文件名）。
    pub name: String,
    pub size_bytes: Option<f64>,
    pub status: ModelStatusDto,
    /// 用途归因：识别 / 合成 / 标点 / 说话人；设备状态行缺项时据此显示白话组件名。
    pub role: ModelRoleDto,
    /// 是否为旁听核心（vad/asr）。核心没有删除入口，后端也拒绝删除。
    pub core: bool,
    /// 一句话：干什么用的、缺了影响什么。
    pub note: String,
    pub source: ModelSourceDto,
    /// 正在排队/复制/下载或最近一次失败；没有任务时为空。
    pub job: Option<ModelJobDto>,
    /// 状态为 `corrupt` 时的白话原因（如“关键文件缺失、损坏或大小不对”）；其它状态为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 属于当前有效计划的成员（与是否在用分开）。
    #[serde(default)]
    pub in_plan: bool,
    /// 本机档位/架构可运行。
    #[serde(default)]
    pub runnable: bool,
    /// `purpose=tts` 的装配引擎（melo/vctk/kokoro）；其它模型为空。
    #[serde(default)]
    pub engine: Option<String>,
    /// `purpose=tts` 能说的语言（zh/en）；其它模型为空。
    #[serde(default)]
    pub languages: Vec<String>,
    /// 该模型是哪些声音槽的候选（`tts_zh`/`tts_en`）；候选判断只在后端。
    #[serde(default)]
    pub voice_slots: Vec<String>,
    /// 当前实际生效的声音槽（该模型在用）。
    #[serde(default)]
    pub in_use_slots: Vec<String>,
}

/// 一条可回收的用户旧副本（推荐包里随包成员的用户根同 artifact）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LeftoverDto {
    pub id: String,
    /// 界面白话名（与 `models_status` 同一套）。
    pub name: String,
    /// 用户副本实际占用的字节（文件/目录递归）。
    pub bytes: f64,
}

/// `models_leftovers` 的返回：旧副本组（总占用 + 逐条字节）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LeftoversDto {
    pub total_bytes: f64,
    pub items: Vec<LeftoverDto>,
}

/// `models_delete_leftover` 的返回：本次释放字节 + 删除后的剩余组。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LeftoverDeleteDto {
    pub freed_bytes: f64,
    pub total_bytes: f64,
    pub items: Vec<LeftoverDto>,
}

fn friendly_name(id: &str, fallback: &str) -> String {
    label(id).map_or_else(|| fallback.to_string(), |(n, _)| n.to_string())
}

fn leftovers_dto(supply: &ModelSupply) -> LeftoversDto {
    let manifest = supply.manifest();
    let mut items: Vec<LeftoverDto> = supply
        .leftover_copies()
        .into_iter()
        .map(|l| {
            let fallback = manifest
                .get(&l.id)
                .map_or_else(|_| l.id.clone(), |e| e.name.clone());
            let name = friendly_name(&l.id, &fallback);
            #[allow(clippy::cast_precision_loss)]
            LeftoverDto {
                id: l.id,
                name,
                bytes: l.bytes as f64,
            }
        })
        .collect();
    items.sort_by(|a, b| a.id.cmp(&b.id));
    let total = items.iter().fold(0.0, |sum, i| sum + i.bytes);
    LeftoversDto {
        total_bytes: total,
        items,
    }
}

/// 组合里的一个槽（`models_set_plan` 的输入与 `PlanDto` 的输出）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PlanSlotDto {
    /// `vad|asr|asr_stream|punct|speaker|tts_zh|tts_en`
    pub slot: String,
    pub model: String,
}

/// `models_set_plan` 的返回：落盘后的有效组合。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PlanDto {
    /// `recommended|minimal|custom`
    pub plan: String,
    /// 规范槽顺序；`plan` 不是 custom 时也给出该预置计划的槽。
    pub slots: Vec<PlanSlotDto>,
}

fn plan_dto(e: &EffectivePlan) -> PlanDto {
    PlanDto {
        plan: e.kind.as_str().to_string(),
        slots: e
            .slots
            .iter()
            .map(|(slot, model)| PlanSlotDto {
                slot: slot.as_str().to_string(),
                model: model.clone(),
            })
            .collect(),
    }
}

/// 安装包/组合/核心就绪的只读快照（向导分流用；前端不猜包型）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PackStatusDto {
    /// `recommended|minimal|broken`
    pub pack: String,
    /// 当前落盘的有效组合：`recommended|minimal|custom`
    pub plan: String,
    /// vad/asr 两个核心槽在本机都就绪。
    pub core_ready: bool,
    /// 本次启动检测到的一次性包型变化：`upgraded|downgraded`；没有则为 `null`。
    pub pack_change: Option<String>,
    /// `pack_change == "downgraded"` 的布尔别名（阻断横幅选“推荐→最小”文案）。
    pub pack_downgraded: bool,
    /// 模型目录所在卷的剩余字节；读不到为 `null`。
    pub disk_free_bytes: Option<f64>,
}

impl From<plan_svc::PlanError> for AppErrorDto {
    fn from(e: plan_svc::PlanError) -> Self {
        match e {
            plan_svc::PlanError::ReadOnly => AppErrorDto {
                code: ptt_core::ErrorCode::Internal.as_str().to_string(),
                user_message: "设置文件是只读的（可能来自更新版本），这次改动没有保存。"
                    .to_string(),
                buttons: Vec::new(),
                retryable: false,
                detail: Some("config_read_only".to_string()),
            },
            plan_svc::PlanError::NotApplicable => AppErrorDto::rejected(
                "plan_not_applicable",
                "这个安装包的模型随应用提供，不能更改组合。",
            ),
            plan_svc::PlanError::Invalid => AppErrorDto::rejected(
                "plan_invalid",
                "这个组合不完整或包含不可用的模型，请重新选择。",
            ),
            plan_svc::PlanError::CoreRequired => AppErrorDto::rejected(
                "models_required",
                "语音检测和主力识别是必需的模型，删掉后旁听会不能用，所以不能删除。",
            ),
            plan_svc::PlanError::Config(err) => err.into(),
        }
    }
}
/// 白话名与用途；未登记的模型回落到清单名。
fn label(id: &str) -> Option<(&'static str, &'static str)> {
    Some(match id {
        "vad" => ("语音检测", "判断会议里什么时候有人在说话。"),
        "asr" => ("语音识别（主力）", "把会议声音转成文字。"),
        "asr_stream" => (
            "实时识别（边说边出字幕）",
            "让字幕边说边出现；缺了字幕会慢半拍。",
        ),
        "punct" => ("中文标点补全", "给识别出的中文加标点；缺了字幕没有标点。"),
        "spk_embed" => ("说话人区分", "分辨是谁在说话；缺了不分人。"),
        "tts_melo" => (
            "中文声音（女声 · 快）",
            "中文翻译的默认朗读声音；缺了中文不能朗读。",
        ),
        "tts_vctk" => (
            "英文声音（男声 · 中低音）",
            "英文翻译的默认朗读声音；缺了英文不能朗读。",
        ),
        "tts_fixed" => (
            "更多声音（Kokoro）",
            "装上后多一批更自然的中文 / 英文声音；不装也能用自带声音。",
        ),
        _ => return None,
    })
}

/// 界面要列出的模型：不含虚拟声卡驱动（在向导里管）、不随包的对照项（`tiers` 为空）、当前机器架构不能用的项。
pub(crate) fn shown_models<'a>(m: &'a Manifest, arch: &str) -> Vec<&'a ModelEntry> {
    m.models
        .iter()
        .filter(|e| e.id != "driver" && !e.tiers.is_empty() && e.arch_ok(arch))
        .collect()
}

/// 模型在安装目录里的落盘名，以及它是不是单个文件（否则是解压出的目录）。
///
/// 名字只来自清单 `name`：单文件就是 `name`，压缩包/仓库目录取 [`ModelEntry::dir_name`]。
/// URL 只用于判断“单文件还是压缩包”，不再从 URL 推导落盘名。
pub(crate) fn artifact(m: &Manifest, e: &ModelEntry) -> (String, bool) {
    let is_file = m.sources(e).first().is_some_and(|s| {
        !is_hf_directory(&s.url)
            && !s
                .url
                .split('?')
                .next()
                .unwrap_or(&s.url)
                .ends_with(".tar.bz2")
    });
    if is_file {
        (e.name.clone(), true)
    } else {
        // 压缩包/仓库目录：解压后的目录名 = 清单名的第一个词（“Qwen3-… (mlx-community)”→“Qwen3-…”）。
        (e.dir_name().to_string(), false)
    }
}

// ───────────── 轻量内容校验 ─────────────
//
// 目录型模型解压后无法用清单里的压缩包 sha256 复核，但只“看目录非空 + 标志文件在”会把
// 截断/全零的关键文件当成就绪（用户选了某声音却一直听见系统音，界面无解释）。这里在不读
// 整个模型的前提下做三项粗检：
//   ① 清单登记的关键文件（`marker_files`）逐个存在、非空、尺寸过下限；
//   ② `.onnx` 关键文件只读前 8 字节校验 ONNX 头（ir_version + 合法 protobuf tag）；
//   ③ 整个目录总大小 ≥ 清单压缩包大小的 60%（本机实测解包/压缩比 1.14–1.47，留足余量）。
// 成本：每个模型 N 次 stat + 至多 N 次 8 字节读（N 为关键文件数；kokoro 约 377 个文件也只
// 是几百次 stat，毫秒级）；不重算任何 GB 级文件的哈希。`models_verify` 仍对单文件重算 sha256。

/// 文本类关键文件（tokens/lexicon）的下限；真实文件远大于此，只用来排除空文件/占位符。
const MIN_TEXT_BYTES: u64 = 16;
/// 二进制关键文件（bpe/voices）与 ONNX 的下限。
const MIN_BINARY_BYTES: u64 = 256;
/// 目录整体大小的下限（相对清单压缩包大小，百分比）。
const MIN_DIR_PERCENT: u64 = 60;

/// 关键文件损坏时的白话原因（设置页在状态旁显示）。
const REASON_CONTENT: &str = "关键文件缺失、损坏或大小不对。点「修复」会重新下载。";
/// 单文件大小与清单登记不符时的白话原因。
const REASON_SIZE: &str = "文件大小和清单对不上，可能没下载完整。点「修复」会重新下载。";

fn is_onnx(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".onnx")
}

/// ONNX ModelProto 头粗检：首个字段是必需的 `ir_version`（tag 0x08 + varint 1..=20），
/// 其后一个字节须是合法 protobuf tag。只读前 8 字节，成本与模型大小无关。
fn onnx_header_ok(p: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(p) else {
        return false;
    };
    let mut buf = [0u8; 8];
    match f.read(&mut buf) {
        // 至少要有 tag + varint + 下一个 tag；ir_version 是本项目的 ONNX 导出器固定首字段。
        Ok(n) if n >= 3 => {
            let version_ok = buf[0] == 0x08 && (1..=20).contains(&buf[1]);
            let next_tag_ok = buf[2] >= 0x08 && matches!(buf[2] & 0x07, 0 | 1 | 2 | 5);
            version_ok && next_tag_ok
        }
        _ => false,
    }
}

/// 单个关键文件的内容粗检（不读整个文件）。
fn key_file_ok(p: &Path) -> bool {
    let Ok(md) = std::fs::metadata(p) else {
        return false;
    };
    if !md.is_file() {
        return false;
    }
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if is_onnx(name) {
        return md.len() >= MIN_BINARY_BYTES && onnx_header_ok(p);
    }
    let min = if name.ends_with(".txt") || name.ends_with(".json") {
        MIN_TEXT_BYTES
    } else {
        MIN_BINARY_BYTES
    };
    md.len() >= min
}

fn dir_total_bytes(dir: &Path) -> u64 {
    walkdir::WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

/// 清单没登记关键文件时的兜底：找目录里第一个 `.onnx`（如 tts_melo 的 `model.onnx`）；
/// 没有 ONNX 就要求至少一个 ≥ [`MIN_BINARY_BYTES`] 的常规文件。
fn dir_has_payload(dir: &Path) -> bool {
    let walk = walkdir::WalkDir::new(dir)
        .max_depth(3)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file());
    let mut any_onnx = false;
    let mut any_big = false;
    for e in walk {
        let name = e.file_name().to_string_lossy();
        if is_onnx(&name) {
            any_onnx = true;
            if key_file_ok(e.path()) {
                return true;
            }
        } else if e.metadata().is_ok_and(|m| m.len() >= MIN_BINARY_BYTES) {
            any_big = true;
        }
    }
    // 有 ONNX 但都没通过头检 = 损坏；没有 ONNX 时退到“至少有一个像样的文件”。
    !any_onnx && any_big
}

/// 目录型模型的内容粗检。
fn dir_content_ok(dir: &Path, e: &ModelEntry) -> bool {
    if let Some(archive) = e.size_bytes {
        let min = archive.saturating_mul(MIN_DIR_PERCENT) / 100;
        if dir_total_bytes(dir) < min {
            return false;
        }
    }
    if e.marker_files.is_empty() {
        return dir_has_payload(dir);
    }
    e.marker_files.iter().all(|f| {
        // marker 允许带子目录，但不得以 `..` 逃出模型目录。
        !f.split(['/', '\\']).any(|seg| seg == "..") && key_file_ok(&dir.join(f))
    })
}

/// 探测结果：状态 + 损坏时的白话原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModelProbe {
    pub status: ModelStatusDto,
    pub reason: Option<&'static str>,
}

impl ModelProbe {
    const fn of(status: ModelStatusDto) -> Self {
        Self {
            status,
            reason: None,
        }
    }

    const fn corrupt(reason: &'static str) -> Self {
        Self {
            status: ModelStatusDto::Corrupt,
            reason: Some(reason),
        }
    }
}

/// 判断一个模型的安装状态。`verify_hash`：单文件模型重算 sha256（慢，仅“检查”时做）。
/// 无论是否 `verify_hash`，都会做轻量内容粗检（目录型模型不再只看 marker 是否存在）。
pub(crate) fn probe_model_detail(
    root: &Path,
    m: &Manifest,
    e: &ModelEntry,
    verify_hash: bool,
) -> ModelProbe {
    let (name, is_file) = artifact(m, e);
    if !safe_artifact_name(&name) {
        return ModelProbe::of(ModelStatusDto::Missing);
    }
    let p = root.join(&name);
    if is_file {
        let Ok(md) = std::fs::metadata(&p) else {
            return ModelProbe::of(ModelStatusDto::Missing);
        };
        if !md.is_file() {
            return ModelProbe::of(ModelStatusDto::Missing);
        }
        if md.len() == 0 {
            return ModelProbe::corrupt(REASON_CONTENT);
        }
        // 清单登记了大小：精确比对（单文件下载/复制后就是原始大小），一次 stat 即可发现截断。
        if e.size_bytes.is_some_and(|expect| md.len() != expect) {
            return ModelProbe::corrupt(REASON_SIZE);
        }
        if verify_hash {
            if let Some(sha) = e.sha256.as_deref() {
                return match sha256_file(&p) {
                    Ok(actual) if actual.eq_ignore_ascii_case(sha.trim()) => {
                        ModelProbe::of(ModelStatusDto::Ready)
                    }
                    _ => ModelProbe::corrupt(REASON_CONTENT),
                };
            }
        }
        ModelProbe::of(ModelStatusDto::Ready)
    } else {
        let non_empty = std::fs::read_dir(&p).is_ok_and(|mut d| d.next().is_some());
        if !non_empty {
            ModelProbe::of(ModelStatusDto::Missing)
        } else if !e.dir_complete(&p) {
            // 目录在但缺清单里的标志性文件：不完整，按损坏处理（修复会重新备齐）。
            ModelProbe::corrupt(REASON_CONTENT)
        } else if !dir_content_ok(&p, e) {
            ModelProbe::corrupt(REASON_CONTENT)
        } else {
            ModelProbe::of(ModelStatusDto::Ready)
        }
    }
}

/// 只要状态的旧入口（供自检/磁盘预检等不需要原因的调用方）。
pub(crate) fn probe_model(
    root: &Path,
    m: &Manifest,
    e: &ModelEntry,
    verify_hash: bool,
) -> ModelStatusDto {
    probe_model_detail(root, m, e, verify_hash).status
}

/// 全部要展示的行。`verify_hash` 同 [`probe_model`]；`only` 只对该模型做哈希校验（其余仍廉价探测）。
/// 随包成员按成员各自的读取根探测，且不做哈希（包完整性由签名保证）。
pub(crate) fn model_rows_for_roots(
    roots: &ModelRoots,
    m: &Manifest,
    arch: &str,
    verify_hash: bool,
    only: Option<&str>,
) -> Vec<ModelRowDto> {
    shown_models(m, arch)
        .into_iter()
        .map(|e| {
            let hash =
                verify_hash && only.is_none_or(|o| o == e.id) && !roots.sealed_member(m, &e.id);
            let name = friendly_name(&e.id, &e.name);
            let note =
                label(&e.id).map_or_else(|| "功能模型。".to_string(), |(_, d)| d.to_string());
            #[allow(clippy::cast_precision_loss)]
            let size_bytes = e.size_bytes.map(|b| b as f64);
            let probe = probe_model_detail(roots.resolve_member(m, &e.id), m, e, hash);
            let status = probe.status;
            ModelRowDto {
                id: e.id.clone(),
                name,
                size_bytes,
                status,
                role: ModelRoleDto::of_id(&e.id),
                core: e.core,
                note,
                // 来源与任务状态由供给服务补（`decorate`）；这里只给不依赖随包目录的默认值。
                source: if status == ModelStatusDto::Ready {
                    ModelSourceDto::Installed
                } else {
                    ModelSourceDto::Download
                },
                job: None,
                reason: probe.reason.map(str::to_string),
                // 计划成员/声音候选由 `annotate_voice_plan` 统一补（后端唯一判断）。
                in_plan: false,
                runnable: false,
                engine: None,
                languages: Vec::new(),
                voice_slots: Vec::new(),
                in_use_slots: Vec::new(),
            }
        })
        .collect()
}

/// 旧入口（单一根）：等价于最小包根上的 [`model_rows_for_roots`]；生产已统一走成员根，仅供测试。
#[cfg(test)]
pub(crate) fn model_rows(
    root: &Path,
    m: &Manifest,
    arch: &str,
    verify_hash: bool,
    only: Option<&str>,
) -> Vec<ModelRowDto> {
    model_rows_for_roots(&ModelRoots::new(root), m, arch, verify_hash, only)
}

fn job_dto(j: &JobSnap) -> ModelJobDto {
    #[allow(clippy::cast_precision_loss)]
    let f = |v: u64| v as f64;
    ModelJobDto {
        state: j.phase.as_str().to_string(),
        done_bytes: f(j.done),
        total_bytes: f(j.total),
        mirror: (!j.mirror.is_empty()).then(|| j.mirror.clone()),
        failure: j.failure.as_ref().map(|x| ModelFailureDto {
            kind: match x.kind {
                FailKind::Download => "download",
                FailKind::Hash => "hash",
                FailKind::DiskFull => "disk_full",
                FailKind::Reinstall => "reinstall",
            }
            .to_string(),
            short_bytes: x.short_bytes.map(f),
            message: x.message.clone(),
        }),
    }
}

/// 补上来源与任务状态，并按档位过滤（`tier` 未知则不过滤）。
pub(crate) fn decorate(
    supply: &ModelSupply,
    mut rows: Vec<ModelRowDto>,
    tier: Option<&str>,
) -> Vec<ModelRowDto> {
    let jobs = supply.jobs();
    let m = supply.manifest();
    rows.retain(|r| {
        m.get(&r.id)
            .is_ok_and(|e| tier.is_none_or(|t| e.tiers.iter().any(|x| x == t)))
    });
    for r in &mut rows {
        let Ok(e) = m.get(&r.id) else { continue };
        r.source = match supply.source_of(e, r.status) {
            Source::Installed => ModelSourceDto::Installed,
            Source::Bundled => ModelSourceDto::Bundled,
            Source::Download => ModelSourceDto::Download,
        };
        // 重启后没有 job：有 `.part` 就是暂停态，行上显示已下载字节（spec §6.9）。
        r.job = jobs.get(&r.id).map(job_dto).or_else(|| {
            if r.status == ModelStatusDto::Ready {
                return None;
            }
            let done = supply.partial_bytes(&r.id);
            (done > 0).then(|| ModelJobDto {
                state: "cancelled".to_string(),
                #[allow(clippy::cast_precision_loss)]
                done_bytes: done as f64,
                #[allow(clippy::cast_precision_loss)]
                total_bytes: e.size_bytes.unwrap_or(0) as f64,
                mirror: None,
                failure: None,
            })
        });
    }
    rows
}

/// 运行期实际生效的声音引擎（auto 按运行时默认解析：中文 melo、英文 vctk）。
pub(crate) fn voice_engines(cfg: &Config) -> BTreeMap<Slot, String> {
    let resolve = |path: &str, fallback: &str| match cfg.get_str(path).unwrap_or("auto") {
        "auto" => fallback.to_string(),
        other => other.to_string(),
    };
    BTreeMap::from([
        (Slot::TtsZh, resolve("voice.zh_engine", "melo")),
        (Slot::TtsEn, resolve("voice.en_engine", "vctk")),
    ])
}

/// 声音槽候选与在用状态（后端唯一判断，spec §6.7）：
/// `purpose=tts` + 语言匹配 + 本机可运行 +（在计划成员内或已就绪）。
///
/// `engines` 是运行期实际生效的引擎（`voice.zh_engine` / `voice.en_engine`，auto 已解析）；
/// 偏好指向的模型引擎与它不一致（例如用户切到系统声音）时，该槽不算“在用”。
///
/// 返回 `id -> (voice_slots, in_use_slots)`；前端只按 `voice_slots` 过滤，不再自己判断候选。
pub(crate) fn annotate_voice_plan(
    rows: &mut [ModelRowDto],
    m: &Manifest,
    slots: &BTreeMap<Slot, String>,
    preferences: &BTreeMap<Slot, String>,
    engines: &BTreeMap<Slot, String>,
    tier: Option<&str>,
    arch: &str,
) {
    let members: BTreeSet<&str> = slots.values().map(String::as_str).collect();
    // 只有真正就绪的行才算“可用”；随包但文件缺失/损坏不参与候选与在用判定。
    let ready: BTreeSet<&str> = rows
        .iter()
        .filter(|r| r.status == ModelStatusDto::Ready)
        .map(|r| r.id.as_str())
        .collect();
    let mut candidates: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for e in &m.models {
        if e.purpose != Some(Purpose::Tts) || !model_supported(e, tier, arch) {
            continue;
        }
        if !members.contains(e.id.as_str()) && !ready.contains(e.id.as_str()) {
            continue;
        }
        let mut voice_slots = Vec::new();
        if e.languages.iter().any(|l| l == "zh") {
            voice_slots.push(Slot::TtsZh.as_str().to_string());
        }
        if e.languages.iter().any(|l| l == "en") {
            voice_slots.push(Slot::TtsEn.as_str().to_string());
        }
        if !voice_slots.is_empty() {
            candidates.insert(e.id.as_str(), voice_slots);
        }
    }
    let mut in_use: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for slot in [Slot::TtsZh, Slot::TtsEn] {
        let chosen = preferences
            .get(&slot)
            .or_else(|| slots.get(&slot))
            .filter(|id| candidates.contains_key(id.as_str()));
        let Some(id) = chosen else { continue };
        // 运行期引擎与偏好模型不一致（含 system）→ 这个模型并没有在该槽发声。
        let engine_matches = engines.get(&slot).is_some_and(|engine| {
            m.get(id)
                .ok()
                .and_then(|e| e.tts_engine.as_deref())
                .is_some_and(|model_engine| model_engine == engine)
        });
        if !engine_matches || !ready.contains(id.as_str()) {
            continue;
        }
        in_use
            .entry(id.as_str())
            .or_default()
            .push(slot.as_str().to_string());
    }
    for r in rows {
        // 层级过滤已在 `decorate` 做过；这里按清单给出的同一档位/架构再算可运行。
        let entry = m.get(&r.id).ok();
        r.in_plan = members.contains(r.id.as_str());
        r.runnable = entry.is_some_and(|e| model_supported(e, tier, arch));
        r.engine = entry.and_then(|e| e.tts_engine.clone());
        r.languages = entry.map(|e| e.languages.clone()).unwrap_or_default();
        r.voice_slots = candidates.get(r.id.as_str()).cloned().unwrap_or_default();
        r.in_use_slots = in_use.get(r.id.as_str()).cloned().unwrap_or_default();
    }
}

/// 当前档位：设置里手动指定（A/B/C）优先，否则取检测到的；都没有则 `None`。
fn current_tier(state: &AppState) -> Option<String> {
    crate::ipc_auto::effective_tier(
        &state.services().config.get(),
        state.services().bench.cached().as_ref(),
    )
}

/// 旁听必需的模型是否都在（供自检）。读不到清单或计划无效时不下结论（`None`）。
pub(crate) fn required_models_ok(config: &ptt_core::Config, roots: &ModelRoots) -> Option<bool> {
    Some(current_plan(config, roots)?.core_ready)
}

/// 当前计划里缺了哪些用途（去重、按槽顺序）。
/// 与 [`required_models_ok`] 刻意分开：后者是「旁听起不起得来」（vad/asr），这里是设备状态「模型」行要显示的缺项归因。
pub(crate) fn required_model_roles_missing(
    config: &ptt_core::Config,
    roots: &ModelRoots,
) -> Option<Vec<ModelRoleDto>> {
    let plan = current_plan(config, roots)?;
    let mut roles = Vec::new();
    for row in plan.rows.iter().filter(|r| r.supported && !r.ready) {
        let role = ModelRoleDto::of_id(&row.model_id);
        if !roles.contains(&role) {
            roles.push(role);
        }
    }
    Some(roles)
}

/// 当前持久化计划在本机的解析结果（含启动修复规则）；就绪按成员各自的读取根探测。
fn current_plan(config: &ptt_core::Config, roots: &ModelRoots) -> Option<ptt_models::Plan> {
    let m = Manifest::parse(MANIFEST_JSON).ok()?;
    let selection = plan_svc::effective(config, &m, roots.pack).selection();
    let ready: std::collections::BTreeSet<String> = member_ids(&m, &selection)
        .ok()?
        .into_iter()
        .filter(|id| {
            m.get(id).is_ok_and(|e| {
                let root = roots.resolve_member(&m, id);
                probe_model(root, &m, e, false) == ModelStatusDto::Ready
            })
        })
        .collect();
    build_model_plan(
        &m,
        &selection,
        None,
        std::env::consts::ARCH,
        &std::collections::BTreeMap::new(),
        &ready,
    )
    .ok()
}

/// 本次查询唯一使用的模型目录（与供给服务的安装目录同源：组合根注入的 `ModelRoots`）。
fn model_dir(state: &AppState) -> PathBuf {
    state.services().model_root().to_path_buf()
}

async fn rows_blocking(
    state: &AppState,
    verify_hash: bool,
    only: Option<String>,
) -> Res<Vec<ModelRowDto>> {
    let supply = Arc::clone(&state.services().models);
    let roots = state.services().model_roots.clone();
    let tier = current_tier(state);
    let cfg = state.services().config.get();
    tauri::async_runtime::spawn_blocking(move || {
        let rows = model_rows_for_roots(
            &roots,
            supply.manifest(),
            supply.arch(),
            verify_hash,
            only.as_deref(),
        );
        let mut rows = decorate(&supply, rows, tier.as_deref());
        let effective = plan_svc::effective(&cfg, supply.manifest(), roots.pack);
        annotate_voice_plan(
            &mut rows,
            supply.manifest(),
            &effective.slots,
            &effective.preferences,
            &voice_engines(&cfg),
            tier.as_deref(),
            supply.arch(),
        );
        rows
    })
    .await
    .map_err(|_| ptt_core::AppError::internal("models_join").into())
}

/// 各模型的安装状态、来源与备齐任务进度（廉价：只看文件在不在，不算哈希）。
#[tauri::command]
#[specta::specta]
pub async fn models_status(state: State<'_, AppState>) -> Res<Vec<ModelRowDto>> {
    rows_blocking(&state, false, None).await
}

/// 推荐包里随包成员留在用户根的旧副本：只列当前不再用于解析、可以回收的副本。
#[tauri::command]
#[specta::specta]
pub async fn models_leftovers(state: State<'_, AppState>) -> Res<LeftoversDto> {
    let supply = Arc::clone(&state.services().models);
    tauri::async_runtime::spawn_blocking(move || leftovers_dto(&supply))
        .await
        .map_err(|_| ptt_core::AppError::internal("models_leftovers_join").into())
}

/// 删除一条旧副本（文件/目录 + 标记 + 暂存）；只调 `ModelSupply::delete_leftover`，不碰计划。
pub(crate) fn delete_leftover_copy(supply: &ModelSupply, model: &str) -> Result<u64, AppErrorDto> {
    match supply.delete_leftover(model) {
        Ok(bytes) => Ok(bytes),
        Err(LeftoverDeleteError::NotLeftover) => Err(AppErrorDto::rejected(
            "not_leftover",
            "这个模型没有可清理的旧副本（可能已经删掉，或随应用提供的副本不可用）。",
        )),
        Err(LeftoverDeleteError::Delete(e)) => {
            tracing::warn!(target: "ptt::app", code = e.code(), "models_delete_leftover failed");
            Err(AppErrorDto::rejected(
                "delete_failed",
                "没能删除旧副本，请退出应用后到应用数据目录里手动删除。",
            ))
        }
    }
}

/// 删除一条旧副本：只落用户根、不改组合；返回释放字节与剩余旧副本组。
#[tauri::command]
#[specta::specta]
pub async fn models_delete_leftover(
    app: AppHandle,
    state: State<'_, AppState>,
    model: String,
) -> Res<LeftoverDeleteDto> {
    let services = state.services();
    let supply = Arc::clone(&services.models);
    ensure_known(supply.manifest(), supply.arch(), &model)?;
    plan_svc::ensure_writable(&services.config)?;
    let running = state.cleanup_busy();
    guard_delete(false, running, supply.is_busy(&model))?;

    let _pause = state.cleanup_pause(&app);
    let s2 = Arc::clone(&supply);
    let id = model.clone();
    let freed = tauri::async_runtime::spawn_blocking(move || delete_leftover_copy(&s2, &id))
        .await
        .map_err(|_| ptt_core::AppError::internal("models_delete_leftover_join"))??;
    let remaining = leftovers_dto(&supply);
    #[allow(clippy::cast_precision_loss)]
    Ok(LeftoverDeleteDto {
        freed_bytes: freed as f64,
        total_bytes: remaining.total_bytes,
        items: remaining.items,
    })
}

/// 包型 + 当前组合 + 核心就绪（只读；判据全在后端，向导按它分流）。
#[tauri::command]
#[specta::specta]
pub fn pack_status(state: State<'_, AppState>) -> Res<PackStatusDto> {
    let services = state.services();
    let cfg = services.config.get();
    let manifest = services.models.manifest();
    let roots = &services.model_roots;
    let pack = roots.pack;
    let plan = plan_svc::effective(&cfg, manifest, roots.pack)
        .kind
        .as_str();
    let core_ready = current_plan(&cfg, roots).is_some_and(|p| p.core_ready);
    let change = services.pack_change();
    #[allow(clippy::cast_precision_loss)]
    let disk_free_bytes = ptt_capability::wizard_steps::DiskProbe::free_bytes(
        &crate::composition::process::SysDiskProbe {
            dir: services.model_root().to_path_buf(),
        },
    )
    .map(|b| b as f64);
    Ok(PackStatusDto {
        pack: pack.as_str().to_string(),
        plan: plan.to_string(),
        core_ready,
        pack_change: change.map(|c| c.as_str().to_string()),
        pack_downgraded: matches!(change, Some(ptt_models::roots::PackChange::Downgraded)),
        disk_free_bytes,
    })
}

/// 校验已装模型：单文件重算 sha256（不符标“已损坏”，不删文件）；`model` 省略 = 全部。返回完整列表。
#[tauri::command]
#[specta::specta]
pub async fn models_verify(
    state: State<'_, AppState>,
    model: Option<String>,
) -> Res<Vec<ModelRowDto>> {
    if let Some(id) = &model {
        ensure_known(
            state.services().models.manifest(),
            state.services().models.arch(),
            id,
        )?;
    }
    rows_blocking(&state, true, model).await
}

fn ensure_known(m: &Manifest, arch: &str, id: &str) -> Result<(), AppErrorDto> {
    if shown_models(m, arch).iter().any(|e| e.id == id) {
        Ok(())
    } else {
        Err(AppErrorDto::rejected("unknown_model", "没有这个模型。"))
    }
}

/// `download_progress` 事件的出口：把供给服务的每次进度快照转成全局事件广播。
fn progress_notifier(app: AppHandle) -> Notify {
    Arc::new(move |id: &str, j: &JobSnap| {
        let st = app.state::<AppState>();
        let ev = st.global_out(|env| {
            crate::ipc_events::download_progress_event(
                env,
                crate::ipc_events::DownloadProgressData {
                    model: id.to_string(),
                    file: j.file.clone(),
                    done_bytes: j.done,
                    total_bytes: j.total,
                    mirror: j.mirror.clone(),
                    state: j.phase.as_str().to_string(),
                },
            )
        });
        crate::ipc::emit_outbound(&app, &ev);
        // 运行期装好声音模型后立刻刷新 TTS 装配：下载前装配出的 `UnavailableEngine` 占位要换成真实引擎，
        // 否则试听会 `rejected:voice_unavailable`、正式合成仍走系统声，直到重启。
        if j.phase == crate::composition::models_svc::Phase::Done {
            crate::composition::tts_wiring::on_model_downloaded(&st, id);
        }
    })
}

/// 磁盘预检（复用 `models_disk_check` 的纯逻辑）：不够就拒绝并说清还差多少，不开始下载。
async fn preflight_disk(state: &AppState, todo: &[String]) -> Result<(), AppErrorDto> {
    let supply = Arc::clone(&state.services().models);
    let roots = state.services().model_roots.clone();
    // 整包资源读不出来：不先卡磁盘，交给供给服务给“重新安装应用”。
    if roots.pack == Pack::Broken {
        return Ok(());
    }
    let ids = todo.to_vec();
    let r = tauri::async_runtime::spawn_blocking(move || {
        let installed = |id: &str| {
            supply.manifest().get(id).is_ok_and(|e| {
                probe_model(
                    roots.resolve_member(supply.manifest(), id),
                    supply.manifest(),
                    e,
                    false,
                ) == ModelStatusDto::Ready
            })
        };
        crate::ipc_wizard::disk_check(
            &ids,
            supply.manifest(),
            &installed,
            &crate::composition::process::SysDiskProbe {
                dir: roots.resolve().to_path_buf(),
            },
        )
    })
    .await
    .map_err(|_| ptt_core::AppError::internal("models_disk_join"))?;
    match r {
        Ok(v) if v.verdict == "insufficient" => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let b = |x: Option<f64>| human_bytes(x.unwrap_or(0.0) as u64);
            Err(AppErrorDto::rejected(
                "disk_insufficient",
                &format!(
                    "磁盘空间不够：需要约 {}，现有 {}，还差约 {}。请清理磁盘后再点“下载”。",
                    b(v.need_bytes),
                    b(v.free_bytes),
                    b(v.short_by)
                ),
            ))
        }
        Ok(_) => Ok(()),
        Err(_) => Err(AppErrorDto::rejected("unknown_model", "没有这个模型。")),
    }
}

/// 开始备齐 `ids`（已展开）里还没装好的；磁盘不够先拒绝。返回最新列表。
async fn begin_download(
    app: AppHandle,
    state: &AppState,
    ids: Vec<String>,
    switch_mirror: bool,
) -> Res<Vec<ModelRowDto>> {
    let rows = rows_blocking(state, false, None).await?;
    let todo: Vec<String> = ids
        .into_iter()
        .filter(|id| {
            rows.iter()
                .find(|r| &r.id == id)
                .is_none_or(|r| r.status != ModelStatusDto::Ready)
        })
        .collect();
    if todo.is_empty() {
        return Ok(rows);
    }
    preflight_disk(state, &todo).await?;
    let accepted = state
        .services()
        .models
        .start(todo, switch_mirror, progress_notifier(app));
    tracing::info!(target: "ptt::app", count = accepted.len(), "models_download started");
    rows_blocking(state, false, None).await
}

/// 自测自动修复 `models_repair`（V2-8c，07 §D1b）：重新备齐当前档位必需且没装好的模型（随包复制或下载，镜像顺序由供给服务决定）。
/// **不等下载完成**——只报"已开始"；磁盘不够/清单读不到 → `Failed`（自测仍报 `models_broken`）。不依赖 `AppHandle`（自测在组合根里装配）。
pub(crate) async fn repair_required_models(
    state: &AppState,
    notify: Notify,
) -> crate::selftest::fix::RepairOutcome {
    use crate::selftest::fix::RepairOutcome;
    // 没有应用数据目录 = 没有安装位置（全内存装配/测试）：不修，更不碰网络。
    if state.services().data_dir.is_none() {
        return RepairOutcome::Failed;
    }
    let supply = Arc::clone(&state.services().models);
    let cfg = state.services().config.get();
    let selection =
        plan_svc::effective(&cfg, supply.manifest(), state.services().model_roots.pack).selection();
    let wanted = supply.plan_ids(&selection, current_tier(state).as_deref());
    let Ok(rows) = rows_blocking(state, false, None).await else {
        return RepairOutcome::Failed;
    };
    let todo: Vec<String> = wanted
        .into_iter()
        .filter(|id| {
            rows.iter()
                .find(|r| &r.id == id)
                .is_none_or(|r| r.status != ModelStatusDto::Ready)
        })
        .collect();
    if todo.is_empty() {
        return RepairOutcome::AlreadyReady;
    }
    if supply.any_active() {
        return RepairOutcome::Started;
    }
    if preflight_disk(state, &todo).await.is_err() {
        return RepairOutcome::Failed;
    }
    if supply.start(todo, false, notify).is_empty() {
        RepairOutcome::Failed
    } else {
        RepairOutcome::Started
    }
}

/// 开始下载/备齐模型。`ids` 为空 = 当前档位必需且还没装好的全部（首启“备齐必需模型”与缺模型横幅 [修复]）；
/// 非空 = 指定模型。已装好的跳过；已在排队/下载的不重复提交。
/// `switch_mirror`：失败后让下一个镜像打头（界面 [换镜像]）。磁盘不够 → `rejected:disk_insufficient`。
/// 进度走 `download_progress` 事件；返回提交后的完整列表。
#[tauri::command]
#[specta::specta]
pub async fn models_download(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
    switch_mirror: Option<bool>,
) -> Res<Vec<ModelRowDto>> {
    let supply = Arc::clone(&state.services().models);
    let wanted = if ids.is_empty() {
        let cfg = state.services().config.get();
        let selection =
            plan_svc::effective(&cfg, supply.manifest(), state.services().model_roots.pack)
                .selection();
        supply.plan_ids(&selection, current_tier(&state).as_deref())
    } else {
        for id in &ids {
            ensure_known(supply.manifest(), supply.arch(), id)?;
        }
        ModelSupply::expand_ids(&ids)
    };
    begin_download(app, &state, wanted, switch_mirror.unwrap_or(false)).await
}

/// 取消全部进行中与排队中的备齐任务（已下载的部分保留，下次续传）。
#[tauri::command]
#[specta::specta]
pub async fn models_cancel(state: State<'_, AppState>) -> Res<()> {
    state.services().models.cancel_all();
    Ok(())
}

/// 删除模型前的守卫（纯函数）：核心模型不能删；会议进行中不删；正在下载/复制的先取消。
pub(crate) fn guard_delete(
    core: bool,
    session_running: bool,
    busy: bool,
) -> Result<(), AppErrorDto> {
    if core {
        return Err(AppErrorDto::rejected(
            "models_required",
            "语音检测和主力识别是必需的模型，删掉后旁听会不能用，所以不能删除。",
        ));
    }
    if session_running {
        return Err(AppErrorDto::rejected(
            "session_running",
            "有会议正在进行，请先结束会议再删除模型。",
        ));
    }
    if busy {
        return Err(AppErrorDto::rejected(
            "models_busy",
            "这个模型正在下载，请先点“取消”再删除。",
        ));
    }
    Ok(())
}

/// 删除前的文件组合决策（纯函数，便于单测）：随包副本 + 用户副本 / 只有随包 / 有用户副本 / 只有 `.part`。
/// 判定规则与文件操作顺序无关；`models_delete` 用它决定 `duplicate`（计划不变）与“随包无删除入口”。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeleteDecision {
    /// 随包副本与用户副本同时存在：用户根那份是旧副本，允许删，计划不变。
    Duplicate,
    /// 只有随包副本、没有用户副本也没有 `.part`：没有可删文件，拒绝。
    BundledOnly,
    /// 有用户副本：走 `prepare_delete`（组合内成员先写新计划）。
    UserCopy,
    /// 没有用户副本，只有 `.part`：只释放暂存字节，不改计划。
    PartialOnly,
}

pub(crate) fn delete_decision(
    bundled: bool,
    user_copy: bool,
    partial_bytes: u64,
) -> DeleteDecision {
    match (bundled, user_copy) {
        (true, true) => DeleteDecision::Duplicate,
        (true, false) if partial_bytes == 0 => DeleteDecision::BundledOnly,
        (_, true) => DeleteDecision::UserCopy,
        _ => DeleteDecision::PartialOnly,
    }
}

/// 删除一个模型。核心模型/会议中/下载中 → `rejected:*`；只读配置 → `config_read_only`（在任何文件操作前）。
/// 组合内成员先写新计划再删文件，删失败回写旧计划（spec §6.6）。
#[tauri::command]
#[specta::specta]
pub async fn models_delete(
    app: AppHandle,
    state: State<'_, AppState>,
    model: String,
) -> Res<Vec<ModelRowDto>> {
    let services = state.services();
    let supply = Arc::clone(&services.models);
    ensure_known(supply.manifest(), supply.arch(), &model)?;

    // 只读守卫必须最先：此时还没有暂停会话、也没有碰任何模型文件。
    plan_svc::ensure_writable(&services.config)?;
    let ids = ModelSupply::expand_ids(std::slice::from_ref(&model));
    let running = state.cleanup_busy(); // D57：记录开∨翻译开才拒；仅字幕收听时自动暂停
    let pack = services.model_roots.pack;
    let cfg = services.config.get();
    let bundled = supply.bundled_available(&model);
    let user_copy = supply.user_copy_exists(&model);
    let decision = delete_decision(bundled, user_copy, supply.partial_bytes(&model));
    // 有随包副本的核心模型，用户根那份只是旧副本：允许删，计划不变。
    let duplicate = decision == DeleteDecision::Duplicate;
    for id in &ids {
        let core = !duplicate && plan_svc::is_core_member(&cfg, supply.manifest(), pack, id);
        guard_delete(core, running, supply.is_busy(id))?;
    }
    // 只有随包副本、没有用户副本也没有 `.part`：没有可删的文件，按“随包无删除入口”拒绝。
    if decision == DeleteDecision::BundledOnly {
        return Err(AppErrorDto::rejected(
            "models_bundled",
            "这个模型随应用提供，不能删除；如果要腾空间，请删除下载副本。",
        ));
    }
    // 只删 `.part` 不是把模型移出计划：没有用户副本时不动组合，只释放暂存字节。
    let prepared = if user_copy {
        let p =
            plan_svc::prepare_delete(&services.config, supply.manifest(), pack, &model, bundled)?;
        // 先写新计划，再删文件；删文件失败再回写旧计划。
        p.commit(&services.config)?;
        Some(p)
    } else {
        None
    };

    let _pause = state.cleanup_pause(&app);
    let s2 = Arc::clone(&supply);
    let joined = tauri::async_runtime::spawn_blocking(move || {
        ids.iter().try_for_each(|id| s2.uninstall(id))
    })
    .await
    .map_err(|e| e.to_string());
    finish_delete(joined, prepared.as_ref(), &services.config)?;
    rows_blocking(&state, false, None).await
}

/// 删除执行结果合流：`join` 失败与 `uninstall` 失败都必须回滚已提交的计划（spec 04:19）。
pub(crate) fn finish_delete(
    joined: Result<Result<(), ptt_models::ModelError>, String>,
    prepared: Option<&plan_svc::PreparedDelete>,
    config: &crate::composition::config_svc::ConfigService,
) -> Res<()> {
    match joined {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(e)) => tracing::warn!(target: "ptt::app", code = e.code(), "models_delete failed"),
        Err(e) => tracing::warn!(target: "ptt::app", err = %e, "models_delete join failed"),
    }
    if let Some(p) = prepared {
        if let Err(re) = p.rollback(config) {
            tracing::error!(target: "ptt::app", err = %re, "models_delete rollback failed");
        }
    }
    Err(AppErrorDto::rejected(
        "delete_failed",
        "没能删除模型文件，请退出应用后到应用数据目录里手动删除。",
    ))
}

/// 应用组合（最小包）：`plan` 为 `recommended|minimal|custom`，`slots` 仅 custom 使用。
/// 推荐包返回 `rejected:plan_not_applicable`；只读配置返回 `config_read_only`；非法组合返回 `rejected:plan_invalid`。
#[tauri::command]
#[specta::specta]
pub async fn models_set_plan(
    app: AppHandle,
    state: State<'_, AppState>,
    plan: String,
    slots: Option<Vec<PlanSlotDto>>,
) -> Res<PlanDto> {
    let kind = PlanKind::from_key(&plan)
        .ok_or_else(|| AppErrorDto::rejected("plan_invalid", "没有这个组合。"))?;
    let services = state.services();
    let slots = slots.map(|list| {
        list.into_iter()
            .map(|s| (s.slot, s.model))
            .collect::<Vec<_>>()
    });
    let e = plan_svc::set_plan(
        &services.config,
        services.models.manifest(),
        services.model_roots.pack,
        kind,
        slots,
    )?;
    // 组合变化会改核心槽就绪与入口缺项：后台重算入口（不阻塞返回）。
    crate::refresh_entry_in_background(&app);
    Ok(plan_dto(&e))
}

/// 把声音槽的首选持久化到 `models.preferences.<slot>`，并同批写 `voice.<lang>_engine`。
/// 候选判断复用 `models_status` 的同一份行结果；候选外/不可运行 → `rejected:preference_invalid`。
#[tauri::command]
#[specta::specta]
pub async fn models_set_preference(
    app: AppHandle,
    state: State<'_, AppState>,
    slot: String,
    model: String,
) -> Res<Vec<ModelRowDto>> {
    let slot_enum = match slot.as_str() {
        "tts_zh" => Slot::TtsZh,
        "tts_en" => Slot::TtsEn,
        _ => {
            return Err(AppErrorDto::rejected(
                "preference_invalid",
                "没有这个声音槽。",
            ))
        }
    };
    let rows = rows_blocking(&state, false, None).await?;
    let row = rows
        .iter()
        .find(|r| r.id == model)
        .ok_or_else(|| AppErrorDto::rejected("preference_invalid", "没有这个模型。"))?;
    if !row.runnable {
        return Err(AppErrorDto::rejected(
            "preference_invalid",
            "这台电脑不能运行这个模型。",
        ));
    }
    if !row.voice_slots.iter().any(|s| s == &slot) {
        return Err(AppErrorDto::rejected(
            "preference_invalid",
            "这个模型现在不能当这个声音槽的首选；请先下载或加入组合。",
        ));
    }
    let Some(engine) = row.engine.as_deref() else {
        return Err(AppErrorDto::rejected(
            "preference_invalid",
            "这个模型不是声音模型。",
        ));
    };
    let lang = if slot_enum == Slot::TtsZh { "zh" } else { "en" };
    let services = state.services();
    let old = services.config.get();
    services.config.set_patch(&serde_json::json!({
        "models": { "preferences": { slot.as_str(): model } },
        "voice": { format!("{lang}_engine"): engine },
    }))?;
    let new = services.config.get();
    // 与 set_config 同一条通知路径：广播配置变更并让运行时重建 TTS。
    let mut applied = crate::ipc_settings::notify_config_change(&app, &state, &old, &new);
    if let Some(o) = state.scene_changed_outbound(None) {
        applied.events.push(o);
    }
    crate::ipc::emit_applied(&app, &applied);
    rows_blocking(&state, false, None).await
}

/// 修复一个模型：先校验；已就绪原样返回；缺失/损坏则重新备齐（随包复制或下载），进度走 `download_progress`。
#[tauri::command]
#[specta::specta]
pub async fn models_repair(
    app: AppHandle,
    state: State<'_, AppState>,
    model: String,
) -> Res<Vec<ModelRowDto>> {
    let supply = Arc::clone(&state.services().models);
    ensure_known(supply.manifest(), supply.arch(), &model)?;
    let rows = rows_blocking(&state, true, Some(model.clone())).await?;
    if rows
        .iter()
        .find(|r| r.id == model)
        .is_some_and(|r| r.status == ModelStatusDto::Ready)
    {
        return Ok(rows);
    }
    // 损坏的单文件由供给服务删除后重来；这里按“未就绪”提交。
    preflight_disk(
        &state,
        &ModelSupply::expand_ids(std::slice::from_ref(&model)),
    )
    .await?;
    let accepted = supply.start(
        ModelSupply::expand_ids(std::slice::from_ref(&model)),
        false,
        progress_notifier(app),
    );
    tracing::info!(target: "ptt::app", count = accepted.len(), "models_repair started");
    rows_blocking(&state, false, None).await
}

// ───────────── 卸载与清理 ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum UninstallItem {
    AppSettings,
    Models,
    History,
    Driver,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct UninstallPlanItem {
    pub item: UninstallItem,
    /// 将处理的位置；没有固定位置的项（驱动）为空串。
    pub path: String,
    pub size: Option<f64>,
    /// 默认勾选（仅应用设置；模型删了不能在应用里重新下载，与历史、音色、驱动一样默认不勾）。
    pub default_checked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct UninstallFailure {
    pub item: UninstallItem,
    /// 白话：没做成的原因与手动步骤。
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, Type)]
pub struct UninstallReport {
    pub cleared: Vec<UninstallItem>,
    pub failed: Vec<UninstallFailure>,
}

const CONFIG_FILE: &str = "config.json";

fn dir_size(p: &Path) -> Option<f64> {
    if !p.exists() {
        return None;
    }
    let total: u64 = walkdir::WalkDir::new(p)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum();
    #[allow(clippy::cast_precision_loss)]
    Some(total as f64)
}

/// 模型目录是否在应用数据目录内（只有这种才允许由卸载删除；环境变量覆盖/开发缓存不动）。
pub(crate) fn models_deletable(data_dir: &Path, model_root: &Path) -> bool {
    let (Ok(d), Ok(m)) = (
        std::fs::canonicalize(data_dir),
        std::fs::canonicalize(model_root),
    ) else {
        return false;
    };
    m != d && m.starts_with(&d)
}

/// 只读：列出可删项与大小。数据目录不可用返回空。
pub(crate) fn build_plan(data_dir: Option<&Path>, model_root: &Path) -> Vec<UninstallPlanItem> {
    let Some(dir) = data_dir else {
        return Vec::new();
    };
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let mut out = Vec::new();
    let cfg = dir.join(CONFIG_FILE);
    #[allow(clippy::cast_precision_loss)]
    out.push(UninstallPlanItem {
        item: UninstallItem::AppSettings,
        path: s(&cfg),
        size: std::fs::metadata(&cfg).ok().map(|m| m.len() as f64),
        default_checked: true,
    });
    if model_root.is_dir() && models_deletable(dir, model_root) {
        out.push(UninstallPlanItem {
            item: UninstallItem::Models,
            path: s(model_root),
            size: dir_size(model_root),
            default_checked: false,
        });
    }
    let db = dir.join(SESSION_DB_FILE);
    let audio = dir.join(AUDIO_DIR);
    let hist = match (dir_size(&db), dir_size(&audio)) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    };
    out.push(UninstallPlanItem {
        item: UninstallItem::History,
        path: s(&db),
        size: hist,
        default_checked: false,
    });
    out.push(UninstallPlanItem {
        item: UninstallItem::Driver,
        path: String::new(),
        size: None,
        default_checked: false,
    });
    out
}

/// 只读：将删除/保留哪些用户数据与大小。
#[tauri::command]
#[specta::specta]
pub async fn uninstall_plan(state: State<'_, AppState>) -> Res<Vec<UninstallPlanItem>> {
    let data_dir = state.services().data_dir.clone();
    let root = model_dir(&state);
    tauri::async_runtime::spawn_blocking(move || build_plan(data_dir.as_deref(), &root))
        .await
        .map_err(|_| ptt_core::AppError::internal("uninstall_plan_join").into())
}

/// 选中的卸载项 → 要交给 `run_erase` 的清除项（模型与驱动不走 `run_erase`）。
pub(crate) fn erase_items_for(items: &[UninstallItem]) -> Vec<privacy::EraseItem> {
    use privacy::EraseItem as E;
    let mut out: Vec<E> = Vec::new();
    for i in items {
        match i {
            UninstallItem::AppSettings => out.push(E::Settings),
            UninstallItem::History => {
                out.extend([E::HistoryAndMinutes, E::AudioCache, E::UsageStats])
            }
            UninstallItem::Models | UninstallItem::Driver => {}
        }
    }
    out.sort();
    out.dedup();
    out
}

fn item_of(e: privacy::EraseItem) -> UninstallItem {
    use privacy::EraseItem as E;
    match e {
        E::Settings => UninstallItem::AppSettings,
        E::HistoryAndMinutes | E::AudioCache | E::UsageStats => UninstallItem::History,
    }
}

const ERASE_FAIL_HINT: &str = "没能删干净。请退出应用后，到应用数据目录里手动删除对应文件。";
const DRIVER_HINT: &str = "虚拟声卡驱动需要管理员权限，这里不会替你删除。需要时请按 BlackHole 官方说明卸载，或在访达里删除 /Library/Audio/Plug-Ins/HAL/BlackHole2ch.driver 后重启电脑。";

/// 把一次 `run_erase` 的结果并入卸载报告（某个卸载项的任一清除项失败就算该项失败）。
pub(crate) fn merge_erase(
    report: &mut UninstallReport,
    asked: &[UninstallItem],
    r: &privacy::EraseReport,
) {
    for it in asked {
        if matches!(it, UninstallItem::Models | UninstallItem::Driver) {
            continue;
        }
        let failed = r.failed.iter().any(|f| item_of(f.item) == *it);
        if failed {
            report.failed.push(UninstallFailure {
                item: *it,
                hint: ERASE_FAIL_HINT.into(),
            });
        } else if r.cleared.iter().any(|c| item_of(*c) == *it) {
            report.cleared.push(*it);
        }
    }
}

/// 删模型目录（仅限应用数据目录内）；返回失败说明。
pub(crate) fn remove_models(data_dir: Option<&Path>, model_root: &Path) -> Result<(), String> {
    let Some(dir) = data_dir else {
        return Err("找不到应用数据目录，没有删除模型。".into());
    };
    if !model_root.exists() {
        return Ok(()); // 本来就没有
    }
    if !models_deletable(dir, model_root) {
        return Err(
            "模型不在应用数据目录里（可能是开发环境或自定义位置），为安全起见没有删除。".into(),
        );
    }
    std::fs::remove_dir_all(model_root)
        .map_err(|_| "没能删除模型文件，请退出应用后手动删除。".to_string())
}

/// 执行前的守卫（纯函数，便于测试）：空选 → `nothing_selected`；模型与不可恢复项都须确认词 →
/// `confirm_mismatch`；会议进行中不得删模型/音色/历史/设置 → `session_running`。
pub(crate) fn guard_uninstall(
    items: &[UninstallItem],
    confirm_text: &str,
    running: bool,
) -> Result<(), AppErrorDto> {
    if items.is_empty() {
        return Err(AppErrorDto::rejected(
            "nothing_selected",
            "请先选择要卸载的内容。",
        ));
    }
    let erase = erase_items_for(items);
    let needs_word = privacy::needs_confirm_word(&erase) || items.contains(&UninstallItem::Models);
    if needs_word && confirm_text.trim() != CONFIRM_WORD {
        return Err(AppErrorDto::rejected(
            "confirm_mismatch",
            "请输入“清除”两个字再确认。",
        ));
    }
    let busy_items = items.iter().any(|i| {
        matches!(
            i,
            UninstallItem::Models | UninstallItem::History | UninstallItem::AppSettings
        )
    });
    if running && busy_items {
        return Err(AppErrorDto::rejected(
            "session_running",
            "有会议正在进行，请先结束会议再清理。",
        ));
    }
    Ok(())
}

/// 卸载含“模型”时，有模型正在下载/复制就拒绝（否则下载会把文件写回刚清空的目录）。
pub(crate) fn guard_models_busy(items: &[UninstallItem], busy: bool) -> Result<(), AppErrorDto> {
    if busy && items.contains(&UninstallItem::Models) {
        return Err(AppErrorDto::rejected(
            "models_busy",
            "有模型正在下载，请先到“语音模型”里点“取消”，再卸载模型。",
        ));
    }
    Ok(())
}

/// 执行卸载清理（不删应用本体）。模型与不可恢复项须 `confirm_text == "清除"`；有会议进行时不得清理。
#[tauri::command]
#[specta::specta]
pub async fn uninstall_run(
    app: AppHandle,
    state: State<'_, AppState>,
    items: Vec<UninstallItem>,
    confirm_text: String,
) -> Res<UninstallReport> {
    guard_uninstall(&items, &confirm_text, state.cleanup_busy())?; // D57：记录开∨翻译开才拒
    guard_models_busy(&items, state.services().models.any_active())?;
    let _pause = state.cleanup_pause(&app);
    let erase = erase_items_for(&items);
    let mut report = UninstallReport::default();
    if !erase.is_empty() {
        let r = crate::ipc_settings::do_erase(&app, &state, erase, &confirm_text)?;
        merge_erase(&mut report, &items, &r);
    }
    if items.contains(&UninstallItem::Models) {
        let data_dir = state.services().data_dir.clone();
        let root = model_dir(&state);
        let r =
            tauri::async_runtime::spawn_blocking(move || remove_models(data_dir.as_deref(), &root))
                .await
                .map_err(|_| ptt_core::AppError::internal("uninstall_models_join"))?;
        match r {
            Ok(()) => report.cleared.push(UninstallItem::Models),
            Err(hint) => report.failed.push(UninstallFailure {
                item: UninstallItem::Models,
                hint,
            }),
        }
    }
    if items.contains(&UninstallItem::Driver) {
        report.failed.push(UninstallFailure {
            item: UninstallItem::Driver,
            hint: DRIVER_HINT.into(),
        });
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::config_svc::ConfigService;
    use privacy::EraseItem as E;

    const SHA_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    /// 模型页/卸载读的目录就是组合根注入的那一份（与供给安装目录同源）。
    #[test]
    fn leftovers_dto_reports_total_and_friendly_name() {
        use ptt_models::roots::ModelRoots;

        let res = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(res.path().join("models")).unwrap();
        std::fs::write(
            res.path().join("model-pack.json"),
            r#"{ "pack": "recommended", "schema_version": 2 }"#,
        )
        .unwrap();
        std::fs::write(res.path().join("models/silero_vad.onnx"), vec![1u8; 4]).unwrap();
        let user = tempfile::tempdir().unwrap();
        std::fs::write(user.path().join("silero_vad.onnx"), vec![2u8; 7]).unwrap();
        let roots = ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        let supply = crate::composition::models_svc::for_roots(&roots);

        let dto = leftovers_dto(&supply);
        assert_eq!(dto.items.len(), 1, "{dto:?}");
        assert_eq!(dto.items[0].id, "vad");
        assert_eq!(dto.items[0].bytes, 7.0);
        assert_eq!(dto.total_bytes, 7.0);
        assert!(
            !dto.items[0].name.contains(".onnx"),
            "旧副本行用白话名：{}",
            dto.items[0].name
        );
    }

    /// 删除一条旧副本只落用户根：文件、标记、暂存一起清掉，返回值是实际释放字节。
    #[test]
    fn delete_leftover_copy_removes_only_the_user_copy() {
        use ptt_models::roots::ModelRoots;

        let res = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(res.path().join("models")).unwrap();
        std::fs::write(
            res.path().join("model-pack.json"),
            r#"{ "pack": "recommended", "schema_version": 2 }"#,
        )
        .unwrap();
        std::fs::write(res.path().join("models/silero_vad.onnx"), vec![1u8; 4]).unwrap();
        let user = tempfile::tempdir().unwrap();
        std::fs::write(user.path().join("silero_vad.onnx"), vec![2u8; 7]).unwrap();
        std::fs::create_dir_all(user.path().join(".installed")).unwrap();
        std::fs::write(user.path().join(".installed/vad"), b"marker").unwrap();
        let roots = ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        let supply = crate::composition::models_svc::for_roots(&roots);

        let freed = delete_leftover_copy(&supply, "vad").expect("旧副本应可删");
        assert_eq!(freed, 7);
        assert!(
            !user.path().join("silero_vad.onnx").exists(),
            "用户根旧副本已删"
        );
        assert!(
            res.path().join("models/silero_vad.onnx").exists(),
            "随包副本不能动"
        );
        assert!(
            !user.path().join(".installed/vad").exists(),
            "对应安装标记随旧副本清掉"
        );
        assert!(supply.leftover_copies().is_empty(), "删后不再列出");
        assert!(
            delete_leftover_copy(&supply, "vad").is_err(),
            "重复删除按非旧副本拒绝"
        );
    }

    #[test]
    fn preference_write_notifies_config_change_once() {
        use crate::composition::config_svc::ConfigService;
        use crate::composition::Services;
        use ptt_models::roots::ModelRoots;
        use std::sync::{Arc, Mutex};
        use tauri::{Listener, Manager};

        let app = tauri::test::mock_app();
        let dir = tempfile::tempdir().unwrap();
        let svc = Services::with_model_roots(
            ModelRoots::new(dir.path()),
            ConfigService::memory(),
            Box::new(ptt_store::MemoryStore::new()),
            None,
            None,
        );
        app.manage(AppState::with_services(svc));
        let state = app.state::<AppState>();

        let old = state.services().config.get();
        state
            .services()
            .config
            .set_patch(&serde_json::json!({
                "models": {"preferences": {"tts_zh": "tts_melo"}},
                "voice": {"zh_engine": "melo"},
            }))
            .unwrap();
        let new = state.services().config.get();

        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = Arc::clone(&seen);
        app.listen(crate::ipc_settings::CONFIG_CHANGED_EVENT, move |event| {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(event.payload()) {
                let paths: Vec<String> = v["paths"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                sink.lock().unwrap().extend(paths);
            }
        });

        let _applied = crate::ipc_settings::notify_config_change(app.handle(), &state, &old, &new);

        let paths = seen.lock().unwrap().clone();
        assert_eq!(
            paths,
            vec![
                "models.preferences.tts_zh".to_string(),
                "voice.zh_engine".to_string()
            ],
            "成功写入必须广播一次 config://changed，且带上两条变化键"
        );
    }

    #[test]
    fn model_dir_uses_the_injected_services_root() {
        use crate::composition::config_svc::ConfigService;
        use crate::composition::Services;
        use ptt_models::roots::ModelRoots;

        let dir = tempfile::tempdir().unwrap();
        let svc = Services::with_model_roots(
            ModelRoots::new(dir.path()),
            ConfigService::memory(),
            Box::new(ptt_store::MemoryStore::new()),
            None,
            None,
        );
        let state = AppState::with_services(svc);
        assert_eq!(model_dir(&state), dir.path());
        assert_eq!(state.services().models.install_dir(), dir.path());
    }

    /// 造一个能通过 ONNX 头粗检的最小字节串（前 8 字节合法，其余补 0）。
    fn onnx_stub(len: usize) -> Vec<u8> {
        let mut v = vec![0u8; len.max(8)];
        v[0] = 0x08; // ir_version tag
        v[1] = 0x07; // ir_version = 7
        v[2] = 0x12; // producer_name tag
        v[3] = 0x04;
        v[4..8].copy_from_slice(b"onnx");
        v
    }

    /// P3-v1-03-8：代码里 Kokoro/asr_stream 实际要求的文件，必须都写进清单 `marker_files`，
    /// 否则“目录看着齐全”的探测会漏判缺文件。
    #[test]
    fn manifest_marker_files_cover_every_file_the_engines_require() {
        let m = Manifest::parse(MANIFEST_JSON).unwrap();
        let has = |id: &str, f: &str| m.get(id).unwrap().marker_files.iter().any(|x| x == f);
        for f in [
            "model.int8.onnx",
            "voices.bin",
            "tokens.txt",
            "lexicon-us-en.txt",
            "lexicon-zh.txt",
        ] {
            assert!(has("tts_fixed", f), "tts_fixed 缺 {f}");
        }
        for f in [
            "encoder.int8.onnx",
            "decoder.onnx",
            "joiner.int8.onnx",
            "tokens.txt",
            "bpe.model",
        ] {
            assert!(has("asr_stream", f), "asr_stream 缺 {f}");
        }
    }

    fn manifest() -> Manifest {
        let json = format!(
            r#"{{
          "schema_version": 1, "install_dir": "x",
          "models": [
            {{"id":"vad","name":"silero_vad.onnx","tiers":["A"],"size_bytes":3,"sha256":"{SHA_ABC}","core":true,
              "urls":{{"github":"https://h/x/silero_vad.onnx"}}}},
            {{"id":"asr","name":"sherpa-onnx-sense-voice-x","tiers":["A"],"size_bytes":9,
              "urls":{{"github":"https://h/x/sherpa-onnx-sense-voice-x.tar.bz2"}}}},
            {{"id":"tts_melo","name":"vits","tiers":[],"urls":{{}}}},
            {{"id":"driver","name":"BlackHole","tiers":["A"],"urls":{{}}}},
            {{"id":"tts_extra","name":"extra-model (mlx)","tiers":["A"],"requires_arch":"arm64",
              "urls":{{"huggingface":"https://huggingface.co/mlx-community/extra-model/tree/main"}}}}
          ]}}"#
        );
        Manifest::parse(&json).unwrap()
    }

    /// 随包成员文件缺失/不可读：即使计划槽与引擎名都匹配，也不能标「在用」。
    #[test]
    fn bundled_but_missing_voice_model_is_not_in_use() {
        let m = Manifest::parse(MANIFEST_JSON).unwrap();
        let user = tempfile::tempdir().unwrap();
        let bundled = tempfile::tempdir().unwrap();
        // 随包目录存在但为空/不完整：来源仍是 bundled，状态不是 ready。
        let melo_dir = m.get("tts_melo").unwrap().dir_name().to_string();
        std::fs::create_dir(bundled.path().join(melo_dir)).unwrap();
        let roots = ModelRoots {
            user_root: user.path().to_path_buf(),
            bundled_root: Some(bundled.path().to_path_buf()),
            pack: Pack::Recommended,
            dev_override: None,
        };
        // 来源由供给服务补（`decorate`），这里用同根造一份。
        let supply = crate::composition::models_svc::for_roots(&roots);
        let mut rows = decorate(
            &supply,
            model_rows_for_roots(&roots, &m, "aarch64", false, None),
            None,
        );
        let cfg = ConfigService::memory();
        let e = plan_svc::effective(&cfg.get(), &m, Pack::Recommended);
        annotate_voice_plan(
            &mut rows,
            &m,
            &e.slots,
            &e.preferences,
            &voice_engines(&cfg.get()),
            Some("A"),
            "aarch64",
        );
        let melo = rows.iter().find(|r| r.id == "tts_melo").unwrap();
        assert_eq!(melo.source, ModelSourceDto::Bundled);
        assert_ne!(melo.status, ModelStatusDto::Ready);
        assert!(melo.in_use_slots.is_empty(), "随包但不可读的成员不算在用");
    }

    #[test]
    fn voice_plan_marks_plan_members_candidates_and_in_use() {
        let m = Manifest::parse(MANIFEST_JSON).unwrap();
        let d = tempfile::tempdir().unwrap();
        let mut rows = model_rows_for_roots(&ModelRoots::new(d.path()), &m, "aarch64", false, None);
        let cfg = ConfigService::memory();
        let e = plan_svc::effective(&cfg.get(), &m, Pack::Recommended);
        annotate_voice_plan(
            &mut rows,
            &m,
            &e.slots,
            &e.preferences,
            &voice_engines(&cfg.get()),
            Some("A"),
            "aarch64",
        );
        let by = |id: &str| rows.iter().find(|r| r.id == id).unwrap();
        assert!(by("tts_melo").in_plan);
        assert_eq!(by("tts_melo").voice_slots, ["tts_zh", "tts_en"]);
        assert!(
            by("tts_melo").in_use_slots.is_empty(),
            "空根目录没就绪：不能标在用"
        );
        assert_eq!(by("tts_melo").engine.as_deref(), Some("melo"));
        assert_eq!(by("tts_vctk").voice_slots, ["tts_en"]);
        assert!(
            by("tts_vctk").in_use_slots.is_empty(),
            "空根目录没就绪：不能标在用"
        );
        // 可选 Kokoro 既不在计划内也没下载：不是候选，不出现在任何声音槽。
        assert!(!by("tts_fixed").in_plan);
        assert!(by("tts_fixed").voice_slots.is_empty());
        assert!(by("tts_fixed").in_use_slots.is_empty());
        // 非 TTS 行没有引擎/语言/槽。
        assert!(by("vad").engine.is_none());
        assert!(by("vad").voice_slots.is_empty());
    }

    #[test]
    fn voice_plan_adds_downloaded_model_and_follows_preference() {
        let m = Manifest::parse(MANIFEST_JSON).unwrap();
        let d = tempfile::tempdir().unwrap();
        let mut rows = model_rows_for_roots(&ModelRoots::new(d.path()), &m, "aarch64", false, None);
        // 模拟 Kokoro 与英文默认 vctk 已就绪（用户目录可读）。
        for id in ["tts_fixed", "tts_vctk"] {
            rows.iter_mut().find(|r| r.id == id).unwrap().status = ModelStatusDto::Ready;
        }
        let cfg = ConfigService::memory();
        cfg.set_patch(&serde_json::json!({
            "models": {"preferences": {"tts_zh": "tts_fixed"}},
            "voice": {"zh_engine": "kokoro"}
        }))
        .unwrap();
        let e = plan_svc::effective(&cfg.get(), &m, Pack::Recommended);
        annotate_voice_plan(
            &mut rows,
            &m,
            &e.slots,
            &e.preferences,
            &voice_engines(&cfg.get()),
            Some("A"),
            "aarch64",
        );
        let by = |id: &str| rows.iter().find(|r| r.id == id).unwrap();
        assert_eq!(by("tts_fixed").voice_slots, ["tts_zh", "tts_en"]);
        assert_eq!(by("tts_fixed").in_use_slots, ["tts_zh"]);
        assert!(by("tts_melo").in_use_slots.is_empty());
        assert_eq!(by("tts_vctk").in_use_slots, ["tts_en"]);
    }

    #[test]
    fn voice_plan_without_plan_tts_slot_has_no_in_use_and_no_candidate() {
        let m = Manifest::parse(MANIFEST_JSON).unwrap();
        let d = tempfile::tempdir().unwrap();
        let mut rows = model_rows_for_roots(&ModelRoots::new(d.path()), &m, "aarch64", false, None);
        // 英文默认 vctk 已就绪，才能算「在用」。
        rows.iter_mut().find(|r| r.id == "tts_vctk").unwrap().status = ModelStatusDto::Ready;
        let cfg = ConfigService::memory();
        // 删除中文声音后的组合：custom 不再含 tts_zh。
        cfg.set_patch(&serde_json::json!({
            "models": {
                "plan": "custom",
                "slots": {"vad": "vad", "asr": "asr", "punct": "punct", "speaker": "spk_embed", "tts_en": "tts_vctk"}
            }
        }))
        .unwrap();
        let e = plan_svc::effective(&cfg.get(), &m, Pack::Minimal);
        annotate_voice_plan(
            &mut rows,
            &m,
            &e.slots,
            &e.preferences,
            &voice_engines(&cfg.get()),
            Some("A"),
            "aarch64",
        );
        let by = |id: &str| rows.iter().find(|r| r.id == id).unwrap();
        assert!(!by("tts_melo").in_plan);
        assert!(by("tts_melo").voice_slots.is_empty());
        assert!(by("tts_melo").in_use_slots.is_empty());
        assert_eq!(by("tts_vctk").in_use_slots, ["tts_en"]);
    }

    #[test]
    fn voice_plan_marks_unrunnable_models_with_no_download_candidate() {
        let m = Manifest::parse(MANIFEST_JSON).unwrap();
        let d = tempfile::tempdir().unwrap();
        let mut rows = model_rows_for_roots(&ModelRoots::new(d.path()), &m, "aarch64", false, None);
        let cfg = ConfigService::memory();
        let e = plan_svc::effective(&cfg.get(), &m, Pack::Recommended);
        // Z 档不存在：所有模型都不可运行。
        annotate_voice_plan(
            &mut rows,
            &m,
            &e.slots,
            &e.preferences,
            &voice_engines(&cfg.get()),
            Some("Z"),
            "aarch64",
        );
        assert!(rows.iter().all(|r| !r.runnable));
        assert!(rows.iter().all(|r| r.voice_slots.is_empty()));
        assert!(rows.iter().all(|r| r.in_use_slots.is_empty()));
    }

    #[test]
    fn voice_plan_system_engine_has_no_in_use_model() {
        let m = Manifest::parse(MANIFEST_JSON).unwrap();
        let d = tempfile::tempdir().unwrap();
        let mut rows = model_rows_for_roots(&ModelRoots::new(d.path()), &m, "aarch64", false, None);
        // 英文默认 vctk 已就绪，才能算「在用」。
        rows.iter_mut().find(|r| r.id == "tts_vctk").unwrap().status = ModelStatusDto::Ready;
        let cfg = ConfigService::memory();
        cfg.set_patch(&serde_json::json!({ "voice": {"zh_engine": "system"} }))
            .unwrap();
        let e = plan_svc::effective(&cfg.get(), &m, Pack::Recommended);
        annotate_voice_plan(
            &mut rows,
            &m,
            &e.slots,
            &e.preferences,
            &voice_engines(&cfg.get()),
            Some("A"),
            "aarch64",
        );
        let by = |id: &str| rows.iter().find(|r| r.id == id).unwrap();
        // 候选仍在（用户还能换回来），但实际在用是系统声音。
        assert_eq!(by("tts_melo").voice_slots, ["tts_zh", "tts_en"]);
        assert!(by("tts_melo").in_use_slots.is_empty());
        assert_eq!(by("tts_vctk").in_use_slots, ["tts_en"]);
    }

    #[test]
    fn artifact_name_comes_from_the_manifest_not_the_url() {
        let json = r#"{
          "schema_version": 1, "install_dir": "x",
          "models": [
            {"id":"f","name":"renamed.onnx","urls":{"github":"https://h/x/original.onnx"}},
            {"id":"d","name":"folder (variant)","urls":{"github":"https://h/x/folder.tar.bz2"}}
          ]}"#;
        let m = Manifest::parse(json).unwrap();
        assert_eq!(
            artifact(&m, m.get("f").unwrap()),
            ("renamed.onnx".to_string(), true)
        );
        assert_eq!(
            artifact(&m, m.get("d").unwrap()),
            ("folder".to_string(), false)
        );
    }

    #[test]
    fn shown_models_skip_driver_unshipped_and_wrong_arch() {
        let m = manifest();
        let a: Vec<_> = shown_models(&m, "aarch64")
            .iter()
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(a, ["vad", "asr", "tts_extra"]);
        let x: Vec<_> = shown_models(&m, "x86_64")
            .iter()
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(x, ["vad", "asr"]);
    }

    #[test]
    fn status_follows_real_files_without_install_markers() {
        let m = manifest();
        let d = tempfile::tempdir().unwrap();
        // 什么都没放：全部缺失。
        let rows = model_rows(d.path(), &m, "aarch64", false, None);
        assert!(rows.iter().all(|r| r.status == ModelStatusDto::Missing));
        // 单文件 + 压缩包解压目录 + HF 目录（取清单名第一个词）。
        std::fs::write(d.path().join("silero_vad.onnx"), b"abc").unwrap();
        std::fs::create_dir(d.path().join("sherpa-onnx-sense-voice-x")).unwrap();
        // 空目录不算已装。
        let rows = model_rows(d.path(), &m, "aarch64", false, None);
        assert_eq!(rows[0].status, ModelStatusDto::Ready);
        assert_eq!(rows[1].status, ModelStatusDto::Missing);
        std::fs::write(
            d.path().join("sherpa-onnx-sense-voice-x/model.onnx"),
            onnx_stub(300),
        )
        .unwrap();
        std::fs::create_dir(d.path().join("extra-model")).unwrap();
        std::fs::write(d.path().join("extra-model/w.bin"), vec![1u8; 300]).unwrap();
        let rows = model_rows(d.path(), &m, "aarch64", false, None);
        assert!(
            rows.iter().all(|r| r.status == ModelStatusDto::Ready),
            "{rows:?}"
        );
        assert_eq!(rows[0].size_bytes, Some(3.0));
        assert!(!rows[0].note.is_empty());
    }

    #[test]
    fn verify_marks_hash_mismatch_corrupt_but_keeps_the_file() {
        let m = manifest();
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("silero_vad.onnx");
        std::fs::write(&p, b"abc").unwrap();
        let ok = model_rows(d.path(), &m, "aarch64", true, None);
        assert_eq!(ok[0].status, ModelStatusDto::Ready);
        std::fs::write(&p, b"abd").unwrap();
        // 不校验时仍显示已就绪；校验后标已损坏，文件还在。
        assert_eq!(
            model_rows(d.path(), &m, "aarch64", false, None)[0].status,
            ModelStatusDto::Ready
        );
        let bad = model_rows(d.path(), &m, "aarch64", true, None);
        assert_eq!(bad[0].status, ModelStatusDto::Corrupt);
        assert!(p.exists());
        // 只校验别的模型时，这个不重算。
        let only = model_rows(d.path(), &m, "aarch64", true, Some("asr"));
        assert_eq!(only[0].status, ModelStatusDto::Ready);
    }

    fn supply_for(m: Manifest, root: &Path) -> ModelSupply {
        ModelSupply::new(
            m,
            root.to_path_buf(),
            "aarch64",
            Arc::new(ptt_models::store::UnlimitedDisk),
        )
    }

    #[test]
    fn decorate_adds_source_job_and_filters_by_tier() {
        let d = tempfile::tempdir().unwrap();
        let bundle = tempfile::tempdir().unwrap();
        std::fs::write(bundle.path().join("silero_vad.onnx"), b"abc").unwrap();
        let s = supply_for(manifest(), d.path());
        s.set_bundle_dir(bundle.path().to_path_buf());
        let rows = model_rows(d.path(), s.manifest(), "aarch64", false, None);
        let out = decorate(&s, rows.clone(), None);
        let by = |id: &str| out.iter().find(|r| r.id == id).unwrap();
        assert_eq!(
            by("vad").source,
            ModelSourceDto::Bundled,
            "随包有、数据目录没有"
        );
        assert_eq!(by("asr").source, ModelSourceDto::Download);
        assert!(out.iter().all(|r| r.job.is_none()));
        // 数据目录里有了 → 已安装。
        std::fs::write(d.path().join("silero_vad.onnx"), b"abc").unwrap();
        let rows = model_rows(d.path(), s.manifest(), "aarch64", false, None);
        assert_eq!(
            decorate(&s, rows, None)[0].source,
            ModelSourceDto::Installed
        );
        // 档位过滤：清单里都是 A 档，B 档下一个都不剩。
        assert!(decorate(&s, rows_all(&s, d.path()), Some("B")).is_empty());
        assert_eq!(decorate(&s, rows_all(&s, d.path()), Some("A")).len(), 3);
    }

    fn rows_all(s: &ModelSupply, root: &Path) -> Vec<ModelRowDto> {
        model_rows(root, s.manifest(), "aarch64", false, None)
    }

    #[test]
    fn decorate_shows_paused_partial_bytes_after_restart() {
        let d = tempfile::tempdir().unwrap();
        let s = supply_for(manifest(), d.path());
        std::fs::create_dir_all(d.path().join(".partial")).unwrap();
        std::fs::write(d.path().join(".partial/vad.part"), b"12345").unwrap();
        // 目录型模型的暂存：已校验的 stage 文件 + 下到一半的 dirpart 文件都算已下载。
        std::fs::create_dir_all(d.path().join(".partial/tts_extra.stage")).unwrap();
        std::fs::write(d.path().join(".partial/tts_extra.stage/w.bin"), b"1234567").unwrap();
        std::fs::create_dir_all(d.path().join(".partial/tts_extra.dirpart")).unwrap();
        std::fs::write(
            d.path().join(".partial/tts_extra.dirpart/file%2Fname.part"),
            b"123",
        )
        .unwrap();
        let rows = model_rows(d.path(), s.manifest(), "aarch64", false, None);
        let out = decorate(&s, rows, None);
        let vad = out.iter().find(|r| r.id == "vad").unwrap();
        let job = vad.job.as_ref().expect("有 .part 应显示暂停态");
        assert_eq!(job.state, "cancelled");
        assert_eq!(job.done_bytes, 5.0);
        assert_eq!(job.total_bytes, vad.size_bytes.unwrap_or(0.0));
        assert!(job.failure.is_none());
        let dir = out.iter().find(|r| r.id == "tts_extra").unwrap();
        let dir_job = dir.job.as_ref().expect("目录暂存也应显示暂停态");
        assert_eq!(dir_job.done_bytes, 10.0);
        assert!(vad.core, "vad 是核心模型");
        assert!(
            out.iter()
                .find(|r| r.id == "tts_extra")
                .is_some_and(|r| !r.core),
            "普通模型不是核心"
        );
    }

    #[test]
    fn job_dto_maps_phase_progress_mirror_and_failure() {
        use crate::composition::models_svc::{Failure, Phase};
        let j = JobSnap {
            phase: Phase::Failed,
            done: 10,
            total: 40,
            mirror: "GitHub".into(),
            file: "a".into(),
            failure: Some(Failure {
                kind: FailKind::DiskFull,
                short_bytes: Some(5),
                message: "空间不够".into(),
            }),
        };
        let d = job_dto(&j);
        assert_eq!(
            (d.state.as_str(), d.done_bytes, d.total_bytes),
            ("failed", 10.0, 40.0)
        );
        assert_eq!(d.mirror.as_deref(), Some("GitHub"));
        let f = d.failure.unwrap();
        assert_eq!((f.kind.as_str(), f.short_bytes), ("disk_full", Some(5.0)));
        let queued = JobSnap {
            phase: Phase::Queued,
            done: 0,
            total: 0,
            mirror: String::new(),
            file: String::new(),
            failure: None,
        };
        assert!(job_dto(&queued).mirror.is_none());
    }

    #[test]
    fn real_manifest_rows_have_plain_notes_and_roles() {
        let m = Manifest::parse(MANIFEST_JSON).unwrap();
        let d = tempfile::tempdir().unwrap();
        let rows = model_rows(d.path(), &m, "aarch64", false, None);
        assert!(rows.iter().all(|r| !r.note.is_empty()));
        let role = |id: &str| rows.iter().find(|r| r.id == id).map(|r| r.role);
        assert_eq!(role("vad"), Some(ModelRoleDto::Asr));
        assert_eq!(role("asr"), Some(ModelRoleDto::Asr));
        assert_eq!(role("asr_stream"), Some(ModelRoleDto::Asr));
        assert_eq!(role("punct"), Some(ModelRoleDto::Punct));
        assert_eq!(role("spk_embed"), Some(ModelRoleDto::Speaker));
        assert_eq!(role("tts_melo"), Some(ModelRoleDto::Tts));
        assert_eq!(role("tts_vctk"), Some(ModelRoleDto::Tts));
        assert_eq!(role("tts_fixed"), Some(ModelRoleDto::Tts));
    }

    #[test]
    fn required_roles_missing_dedupes_asr_and_keeps_manifest_order() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            required_model_roles_missing(&ptt_core::Config::default(), &ModelRoots::new(d.path()),)
                .unwrap(),
            vec![
                ModelRoleDto::Asr,
                ModelRoleDto::Punct,
                ModelRoleDto::Speaker,
                ModelRoleDto::Tts
            ]
        );
        assert_eq!(ModelRoleDto::of_id("unknown-model"), ModelRoleDto::Other);
    }

    #[test]
    fn delete_guard_protects_required_running_and_busy() {
        let tag = |r: Result<(), AppErrorDto>| r.err().and_then(|e| e.detail);
        assert_eq!(
            tag(guard_delete(true, false, false)).as_deref(),
            Some("rejected:models_required")
        );
        assert_eq!(
            tag(guard_delete(false, true, false)).as_deref(),
            Some("rejected:session_running")
        );
        assert_eq!(
            tag(guard_delete(false, false, true)).as_deref(),
            Some("rejected:models_busy")
        );
        assert!(guard_delete(false, false, false).is_ok());
    }

    #[test]
    fn uninstall_with_models_is_refused_while_a_download_runs() {
        let tag = |r: Result<(), AppErrorDto>| r.err().and_then(|e| e.detail);
        assert_eq!(
            tag(guard_models_busy(&[UninstallItem::Models], true)).as_deref(),
            Some("rejected:models_busy")
        );
        assert!(guard_models_busy(&[UninstallItem::Models], false).is_ok());
        assert!(guard_models_busy(&[UninstallItem::History], true).is_ok());
    }

    #[tokio::test]
    async fn supply_refuses_to_uninstall_a_busy_model_and_keeps_files_and_job() {
        let d = tempfile::tempdir().unwrap();
        let s = Arc::new(supply_for(manifest(), d.path()));
        std::fs::write(d.path().join("silero_vad.onnx"), b"abc").unwrap();
        let n: Notify = Arc::new(|_, _| {});
        // 排队即视为进行中（任务在后台跑，尚未完成时）。
        let started = s.start(vec!["vad".into()], false, n);
        assert_eq!(started, vec!["vad".to_string()]);
        if s.is_busy("vad") {
            assert!(s.any_active());
            assert!(s.uninstall("vad").is_err());
            assert!(d.path().join("silero_vad.onnx").exists());
        }
        // 取消并等任务收尾后可以删。
        s.cancel_all();
        for _ in 0..200 {
            if !s.any_active() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!s.any_active());
        s.uninstall("vad").unwrap();
        assert!(s.job("vad").is_none());
        assert!(!d.path().join("silero_vad.onnx").exists());
        assert!(!d.path().join(".partial").join("vad.part").exists());
    }

    #[test]
    fn directory_model_missing_a_marker_file_is_corrupt_not_ready() {
        let m = Manifest::parse(
            r#"{"schema_version":1,"install_dir":"x","models":[{"id":"asr","name":"pkg","tiers":["A"],
              "marker_files":["model.onnx","tokens.txt"],"urls":{"github":"https://h/x/pkg.tar.bz2"}}]}"#,
        )
        .unwrap();
        let d = tempfile::tempdir().unwrap();
        let e = m.get("asr").unwrap();
        assert_eq!(probe_model(d.path(), &m, e, false), ModelStatusDto::Missing);
        std::fs::create_dir(d.path().join("pkg")).unwrap();
        std::fs::write(d.path().join("pkg/model.onnx"), onnx_stub(300)).unwrap();
        assert_eq!(probe_model(d.path(), &m, e, false), ModelStatusDto::Corrupt);
        std::fs::write(d.path().join("pkg/tokens.txt"), vec![b'x'; 16]).unwrap();
        assert_eq!(probe_model(d.path(), &m, e, false), ModelStatusDto::Ready);
    }

    #[test]
    fn directory_model_with_zeroed_or_truncated_key_file_is_corrupt() {
        let m = Manifest::parse(
            r#"{"schema_version":1,"install_dir":"x","models":[{"id":"asr","name":"pkg","tiers":["A"],
              "size_bytes":1000,"marker_files":["model.onnx","tokens.txt"],
              "urls":{"github":"https://h/x/pkg.tar.bz2"}}]}"#,
        )
        .unwrap();
        let d = tempfile::tempdir().unwrap();
        let e = m.get("asr").unwrap();
        let dir = d.path().join("pkg");
        std::fs::create_dir(&dir).unwrap();
        // 关键文件都在、大小也够，但 ONNX 是全零（下载中断/占位）：头检失败 → 损坏。
        std::fs::write(dir.join("model.onnx"), vec![0u8; 700]).unwrap();
        std::fs::write(dir.join("tokens.txt"), vec![b'x'; 100]).unwrap();
        let probe = probe_model_detail(d.path(), &m, e, false);
        assert_eq!(probe.status, ModelStatusDto::Corrupt);
        assert_eq!(probe.reason, Some(REASON_CONTENT));
        // ONNX 头正常，但整个目录太小（只解出一部分）→ 损坏。
        std::fs::write(dir.join("model.onnx"), onnx_stub(400)).unwrap();
        std::fs::write(dir.join("tokens.txt"), vec![b'x'; 100]).unwrap();
        let probe = probe_model_detail(d.path(), &m, e, false);
        assert_eq!(probe.status, ModelStatusDto::Corrupt, "总大小 500 < 600");
        assert_eq!(probe.reason, Some(REASON_CONTENT));
        // 达到大小下限且头正常 → 就绪。
        std::fs::write(dir.join("model.onnx"), onnx_stub(500)).unwrap();
        std::fs::write(dir.join("tokens.txt"), vec![b'x'; 100]).unwrap();
        assert_eq!(probe_model(d.path(), &m, e, false), ModelStatusDto::Ready);
    }

    #[test]
    fn single_file_with_wrong_size_is_corrupt_before_hashing() {
        let m = manifest();
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("silero_vad.onnx");
        std::fs::write(&p, b"ab").unwrap(); // 清单登记 3 字节
        let probe = probe_model_detail(d.path(), &m, m.get("vad").unwrap(), false);
        assert_eq!(probe.status, ModelStatusDto::Corrupt);
        assert_eq!(probe.reason, Some(REASON_SIZE));
    }

    #[tokio::test]
    async fn uninstall_through_supply_removes_installed_optional_model() {
        let d = tempfile::tempdir().unwrap();
        let s = supply_for(manifest(), d.path());
        std::fs::create_dir(d.path().join("extra-model")).unwrap();
        std::fs::write(d.path().join("extra-model/w.bin"), b"1").unwrap();
        std::fs::write(d.path().join("silero_vad.onnx"), b"abc").unwrap();
        s.uninstall("tts_extra").unwrap();
        assert!(!d.path().join("extra-model").exists());
        assert!(d.path().join("silero_vad.onnx").exists(), "别的模型不动");
    }

    #[test]
    fn unknown_or_hidden_models_are_rejected_before_any_download() {
        let m = manifest();
        assert!(ensure_known(&m, "aarch64", "vad").is_ok());
        for id in ["driver", "tts_melo", "nope"] {
            let e = ensure_known(&m, "aarch64", id).unwrap_err();
            assert_eq!(e.detail.as_deref(), Some("rejected:unknown_model"), "{id}");
        }
        // 架构不符的（该模型只在 arm64）不能下载。
        assert!(ensure_known(&m, "x86_64", "tts_extra").is_err());
    }

    #[test]
    fn real_manifest_lists_core_models_with_friendly_names() {
        let m = Manifest::parse(MANIFEST_JSON).unwrap();
        let d = tempfile::tempdir().unwrap();
        let rows = model_rows(d.path(), &m, "aarch64", false, None);
        let core_ids: Vec<&str> = m
            .models
            .iter()
            .filter(|e| {
                matches!(
                    e.purpose,
                    Some(ptt_models::Purpose::Vad | ptt_models::Purpose::Asr)
                )
            })
            .map(|e| e.id.as_str())
            .collect();
        for id in core_ids {
            let r = rows.iter().find(|r| r.id == id).expect(id);
            assert_eq!(r.status, ModelStatusDto::Missing);
            assert!(
                !r.name.contains(".onnx") && !r.name.contains("sherpa"),
                "{}",
                r.name
            );
        }
        assert!(rows.iter().all(|r| r.id != "driver"));
        assert_eq!(
            required_models_ok(&ptt_core::Config::default(), &ModelRoots::new(d.path())),
            Some(false)
        );
    }

    #[test]
    fn plan_lists_user_data_with_sizes_and_defaults() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(CONFIG_FILE), b"{}").unwrap();
        std::fs::write(d.path().join(SESSION_DB_FILE), vec![0u8; 50]).unwrap();
        let models = d.path().join("models");
        std::fs::create_dir(&models).unwrap();
        std::fs::write(models.join("m.bin"), vec![0u8; 10]).unwrap();
        let plan = build_plan(Some(d.path()), &models);
        let get = |i| plan.iter().find(|p| p.item == i).unwrap();
        assert_eq!(get(UninstallItem::AppSettings).size, Some(2.0));
        assert!(get(UninstallItem::AppSettings).default_checked);
        assert_eq!(get(UninstallItem::Models).size, Some(10.0));
        assert!(!get(UninstallItem::Models).default_checked);
        assert_eq!(get(UninstallItem::History).size, Some(50.0));
        assert!(!get(UninstallItem::Driver).default_checked);
        // 数据目录之外的模型目录（环境变量/开发缓存）不列入。
        let other = tempfile::tempdir().unwrap();
        let plan = build_plan(Some(d.path()), other.path());
        assert!(plan.iter().all(|p| p.item != UninstallItem::Models));
        assert!(build_plan(None, &models).is_empty());
    }

    #[test]
    fn remove_models_refuses_outside_data_dir_and_removes_inside() {
        let data = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("keep.bin"), b"1").unwrap();
        assert!(remove_models(Some(data.path()), outside.path()).is_err());
        assert!(outside.path().join("keep.bin").exists());
        // 数据目录本身不能当模型目录删。
        assert!(remove_models(Some(data.path()), data.path()).is_err());
        let inside = data.path().join("models");
        std::fs::create_dir(&inside).unwrap();
        std::fs::write(inside.join("m.bin"), b"1").unwrap();
        assert!(remove_models(Some(data.path()), &inside).is_ok());
        assert!(!inside.exists());
        assert!(remove_models(None, &inside).is_err());
    }

    #[test]
    fn selection_maps_to_erase_items_and_reports_back() {
        assert!(erase_items_for(&[UninstallItem::Models, UninstallItem::Driver]).is_empty());
        let e = erase_items_for(&[
            UninstallItem::History,
            UninstallItem::AppSettings,
            UninstallItem::History,
        ]);
        assert_eq!(
            e,
            [
                E::AudioCache,
                E::UsageStats,
                E::HistoryAndMinutes,
                E::Settings
            ]
        );
        assert!(privacy::needs_confirm_word(&e));
        // 回报：历史下任一子项失败 → 历史算失败；设置成功 → 已清理。
        let asked = [
            UninstallItem::History,
            UninstallItem::AppSettings,
            UninstallItem::Models,
        ];
        let r = privacy::EraseReport {
            cleared: vec![E::AudioCache, E::Settings],
            failed: vec![privacy::EraseFailure {
                item: E::HistoryAndMinutes,
                residual: vec!["x".into()],
            }],
        };
        let mut rep = UninstallReport::default();
        merge_erase(&mut rep, &asked, &r);
        assert_eq!(rep.cleared, [UninstallItem::AppSettings]);
        assert_eq!(rep.failed.len(), 1);
        assert_eq!(rep.failed[0].item, UninstallItem::History);
        assert!(!rep.failed[0].hint.contains("E_"));
    }

    fn tag(r: Result<(), AppErrorDto>) -> Option<String> {
        r.err().and_then(|e| e.detail)
    }

    #[test]
    fn guard_rejects_empty_selection() {
        assert_eq!(
            tag(guard_uninstall(&[], "清除", false)).as_deref(),
            Some("rejected:nothing_selected")
        );
    }

    #[test]
    fn guard_requires_confirm_word_for_models_and_irreversible_items() {
        for it in [
            UninstallItem::Models,
            UninstallItem::History,
            UninstallItem::AppSettings,
        ] {
            assert_eq!(
                tag(guard_uninstall(&[it], "", false)).as_deref(),
                Some("rejected:confirm_mismatch"),
                "{it:?}"
            );
            assert_eq!(
                tag(guard_uninstall(&[it], "确认", false)).as_deref(),
                Some("rejected:confirm_mismatch"),
                "{it:?}"
            );
            assert!(guard_uninstall(&[it], " 清除 ", false).is_ok(), "{it:?}");
        }
        // 驱动只给手动步骤，不删东西，无需确认词。
        assert!(guard_uninstall(&[UninstallItem::Driver], "", false).is_ok());
    }

    #[test]
    fn guard_rejects_models_voices_history_while_a_session_runs() {
        for it in [
            UninstallItem::Models,
            UninstallItem::History,
            UninstallItem::AppSettings,
        ] {
            assert_eq!(
                tag(guard_uninstall(&[it], "清除", true)).as_deref(),
                Some("rejected:session_running"),
                "{it:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn models_deletable_rejects_symlink_pointing_outside_data_dir() {
        let data = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("keep.bin"), b"1").unwrap();
        let link = data.path().join("models");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        assert!(!models_deletable(data.path(), &link));
        assert!(remove_models(Some(data.path()), &link).is_err());
        assert!(outside.path().join("keep.bin").exists());
        assert!(build_plan(Some(data.path()), &link)
            .iter()
            .all(|p| p.item != UninstallItem::Models));
    }

    #[test]
    fn plan_and_selection_never_touch_the_app_bundle() {
        let d = tempfile::tempdir().unwrap();
        let plan = build_plan(Some(d.path()), &d.path().join("models"));
        for p in plan {
            assert!(
                p.path.is_empty() || Path::new(&p.path).starts_with(d.path()),
                "{}",
                p.path
            );
        }
    }

    /// 推荐包：状态行按成员各自的根探测；bundled 成员即使 `verify` 也不哈希。
    #[test]
    fn status_rows_read_bundled_members_in_place() {
        let m = Manifest::parse(
            r#"{
              "schema_version": 2, "install_dir": "x",
              "models": [
                {"id":"vad","name":"silero_vad.onnx","purpose":"vad","core":true,
                 "license":{"id":"MIT","notice":"vad"},"tiers":["A"],"size_bytes":3,"sha256":"deadbeef",
                 "urls":{"github":"https://h/x/silero_vad.onnx"}},
                {"id":"asr","name":"sherpa-onnx-sense-voice-x","purpose":"asr","core":true,
                 "license":{"id":"MIT","notice":"asr"},"tiers":["A"],
                 "urls":{"github":"https://h/x/sherpa-onnx-sense-voice-x.tar.bz2"}},
                {"id":"asr_stream","name":"stream","purpose":"asr_stream",
                 "license":{"id":"MIT","notice":"stream"},"tiers":["A"],
                 "urls":{"github":"https://h/x/stream.tar.bz2"}}
              ],
              "profiles": {
                "recommended": {"slots":{"vad":"vad","asr":"asr","asr_stream":"asr_stream"}},
                "minimal": {"slots":{"vad":"vad","asr":"asr"}}
              }
            }"#,
        )
        .unwrap();
        let user = tempfile::tempdir().unwrap(); // 首启：user 目录为空
        let bundled = tempfile::tempdir().unwrap();
        std::fs::write(bundled.path().join("silero_vad.onnx"), b"abc").unwrap();
        let roots = ModelRoots {
            user_root: user.path().to_path_buf(),
            bundled_root: Some(bundled.path().to_path_buf()),
            pack: ptt_models::roots::Pack::Recommended,
            dev_override: None,
        };
        let rows = model_rows_for_roots(&roots, &m, "aarch64", false, None);
        assert_eq!(rows[0].status, ModelStatusDto::Ready);
        assert_eq!(rows[1].status, ModelStatusDto::Missing);
        // 显式 verify 也不对随包成员做哈希（sha 在清单里是错的，仍 Ready）。
        let rows = model_rows_for_roots(&roots, &m, "aarch64", true, None);
        assert_eq!(rows[0].status, ModelStatusDto::Ready);
    }

    /// 05：目录型随包成员的 `marker_files` 校验生效——缺一个就判损坏，不因“随包”放行。
    #[test]
    fn bundled_directory_member_requires_every_marker_file() {
        let m = Manifest::parse(
            r#"{
              "schema_version": 2, "install_dir": "x",
              "models": [
                {"id":"vad","name":"silero_vad.onnx","purpose":"vad","core":true,
                 "license":{"id":"MIT","notice":"vad"},"tiers":["A"],
                 "urls":{"github":"https://h/x/silero_vad.onnx"}},
                {"id":"asr","name":"sv","purpose":"asr","core":true,
                 "license":{"id":"MIT","notice":"asr"},"tiers":["A"],
                 "urls":{"github":"https://h/x/sv.tar.bz2"}},
                {"id":"punct","name":"punct-exact","purpose":"punct",
                 "license":{"id":"MIT","notice":"punct"},"tiers":["A"],
                 "marker_files":["model.int8.onnx","tokens.json"],
                 "urls":{"github":"https://h/x/punct.tar.bz2"}},
                {"id":"asr_stream","name":"stream","purpose":"asr_stream",
                 "license":{"id":"MIT","notice":"stream"},"tiers":["A"],
                 "urls":{"github":"https://h/x/stream.tar.bz2"}}
              ],
              "profiles": {
                "recommended": {"slots":{"vad":"vad","asr":"asr","punct":"punct","asr_stream":"asr_stream"}},
                "minimal": {"slots":{"vad":"vad","asr":"asr"}}
              }
            }"#,
        )
        .unwrap();
        let user = tempfile::tempdir().unwrap();
        let bundled = tempfile::tempdir().unwrap();
        std::fs::write(bundled.path().join("silero_vad.onnx"), b"abc").unwrap();
        let punct = bundled.path().join("punct-exact");
        std::fs::create_dir_all(&punct).unwrap();
        // 合法 ONNX 头（≥256B）与文本关键文件（≥16B），先证明齐全时 Ready。
        let mut onnx = vec![0x08, 0x07, 0x12, 0x00];
        onnx.resize(256, 0);
        std::fs::write(punct.join("model.int8.onnx"), &onnx).unwrap();
        std::fs::write(punct.join("tokens.json"), b"{\"tokens\":[\"a\"]}").unwrap();
        let roots = ModelRoots {
            user_root: user.path().to_path_buf(),
            bundled_root: Some(bundled.path().to_path_buf()),
            pack: ptt_models::roots::Pack::Recommended,
            dev_override: None,
        };
        let status = |roots: &ModelRoots| {
            model_rows_for_roots(roots, &m, "aarch64", false, None)
                .into_iter()
                .find(|r| r.id == "punct")
                .expect("punct row")
                .status
        };
        assert_eq!(status(&roots), ModelStatusDto::Ready);
        std::fs::remove_file(punct.join("tokens.json")).unwrap();
        assert_eq!(status(&roots), ModelStatusDto::Corrupt);
    }

    /// 05：卸载计划只指向 user 根；Resources 永远不在可删范围内。
    #[test]
    fn uninstall_targets_user_root_not_bundled_resources() {
        use ptt_models::roots::{BUNDLE_SUBDIR, PACK_MARKER};
        let data = tempfile::tempdir().unwrap();
        let res = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(res.path().join(BUNDLE_SUBDIR)).unwrap();
        std::fs::write(
            res.path().join(PACK_MARKER),
            r#"{ "pack": "recommended", "schema_version": 2 }"#,
        )
        .unwrap();
        let user_models = data.path().join("models");
        std::fs::create_dir_all(&user_models).unwrap();
        std::fs::write(user_models.join("downloaded.bin"), b"x").unwrap();
        let roots = ModelRoots::with_resource_dir(&user_models, Some(res.path()));
        let plan = build_plan(Some(data.path()), roots.resolve());
        let models = plan
            .iter()
            .find(|p| p.item == UninstallItem::Models)
            .expect("user 根存在时可清理");
        assert_eq!(Path::new(&models.path), user_models);
        assert!(!Path::new(&models.path).starts_with(res.path()));
        assert!(!models_deletable(data.path(), &roots.bundled_root.unwrap()));
    }

    /// 删除决策：随包 + 用户副本 = 旧副本可删（duplicate，计划不变），即使它是核心模型。
    #[test]
    fn delete_decision_treats_bundled_plus_user_copy_as_removable_duplicate() {
        assert_eq!(delete_decision(true, true, 0), DeleteDecision::Duplicate);
        assert_eq!(delete_decision(true, true, 4096), DeleteDecision::Duplicate);
        // 用户副本存在、随包副本不在：按普通删除走计划修复。
        assert_eq!(delete_decision(false, true, 0), DeleteDecision::UserCopy);
        // 只剩随包副本且没有暂存：没有可删文件。
        assert_eq!(delete_decision(true, false, 0), DeleteDecision::BundledOnly);
        // 只剩随包副本但有 `.part`：只清暂存。
        assert_eq!(delete_decision(true, false, 7), DeleteDecision::PartialOnly);
        assert_eq!(
            delete_decision(false, false, 7),
            DeleteDecision::PartialOnly
        );
    }

    /// 随包无删除入口：决策不得把它当成 duplicate 或可走计划修复的用户副本。
    #[test]
    fn delete_decision_bundled_only_is_refused() {
        let d = delete_decision(true, false, 0);
        assert_ne!(d, DeleteDecision::Duplicate);
        assert_ne!(d, DeleteDecision::UserCopy);
        assert_eq!(d, DeleteDecision::BundledOnly);
    }

    /// 删文件失败回滚：组合内成员先写新计划，uninstall 失败后必须回写旧计划（spec §6.6）。
    #[test]
    fn delete_rollback_restores_the_plan_after_uninstall_failure() {
        let m = Manifest::parse(MANIFEST_JSON).unwrap();
        let c = ConfigService::memory();
        let before = c.get().get("models").cloned().expect("models 段");
        let p = plan_svc::prepare_delete(&c, &m, Pack::Minimal, "tts_melo", false)
            .expect("声音槽成员可删");
        p.commit(&c).unwrap();
        let after = c.get().get("models").cloned().unwrap();
        assert_ne!(after, before, "组合内成员删除先写新计划");

        // `models_delete` 在 uninstall 返回 Err 时走同一段回滚。
        p.rollback(&c).unwrap();
        assert_eq!(
            c.get().get("models").cloned().unwrap(),
            before,
            "删除失败必须回写旧计划"
        );
    }

    /// `spawn_blocking` join 失败（panic/取消）也必须回滚已提交的计划，不能留下新计划。
    #[test]
    fn delete_join_failure_rolls_back_the_committed_plan() {
        let m = Manifest::parse(MANIFEST_JSON).unwrap();
        let c = ConfigService::memory();
        c.set_patch(&serde_json::json!({
            "models": {"plan": "recommended", "preferences": {"tts_zh": "tts_fixed"}}
        }))
        .unwrap();
        let before = c.get().get("models").cloned().expect("models 段");
        let p = plan_svc::prepare_delete(&c, &m, Pack::Recommended, "tts_fixed", false).unwrap();
        p.commit(&c).unwrap();
        assert_ne!(c.get().get("models").cloned().unwrap(), before);

        let err = finish_delete(Err("task panicked".to_string()), Some(&p), &c).unwrap_err();
        assert_eq!(err.detail.as_deref(), Some("rejected:delete_failed"));
        assert_eq!(
            c.get().get("models").cloned().unwrap(),
            before,
            "join 失败必须走同一补偿分支回写旧计划"
        );
    }
}
