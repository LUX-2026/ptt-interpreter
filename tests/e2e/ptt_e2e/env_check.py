"""环境预检（只读）：scripts/e2e-doctor.sh 与 L3 用例的 SKIP 判定共用这一份。

铁律：只读——绝不修改系统设置、不触发权限弹窗、不处理密码。缺“只能用户点”的项时，给出精确的授权清单。
每项 Check 的 `owner`：
  - `setup`  ：scripts/e2e-setup.sh 可以自动补（装依赖、构建 app）
  - `user`   ：只能用户操作（系统设置授权、装驱动）；`action` 是原样可照做的一句话
  - `info`   ：只是信息（可选能力）
"""

from __future__ import annotations

import importlib
import json
import os
import plistlib
import shutil
import subprocess
import sys
from dataclasses import asdict, dataclass, field
from pathlib import Path

from . import l4, models, paths

OK, MISSING, WARN, UNKNOWN = "ok", "missing", "warn", "unknown"
HAL = Path("/Library/Audio/Plug-Ins/HAL")


@dataclass
class Check:
    id: str
    title: str
    status: str
    detail: str = ""
    owner: str = "info"  # setup | user | info
    action: str = ""
    required_for: list[str] = field(default_factory=list)  # 例 ["l3"]、["l3:m3a"]


def _run(cmd: list[str], timeout: int = 20) -> tuple[int, str]:
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
        return r.returncode, (r.stdout + r.stderr).strip()
    except Exception as e:  # noqa: BLE001
        return 127, str(e)


def host_hint() -> str:
    return "运行测试的应用（你平时执行 scripts/e2e.sh 的终端，或 Claude 桌面应用）"


# ───────────── 依赖与工具 ─────────────

def check_python_deps() -> list[Check]:
    out = []
    for mod, extra, why in [("numpy", "", "度量"), ("soundfile", "", "wav 读写"), ("rapidfuzz", "", "文本相似度"),
                            ("sounddevice", "device", "播放/录回"), ("Quartz", "device", "CGEvent/权限查询"),
                            ("AVFoundation", "device", "麦克风授权查询"), ("sherpa_onnx", "asr", "本地转写")]:
        try:
            importlib.import_module(mod)
            out.append(Check(f"py.{mod}", f"Python 依赖 {mod}", OK, why))
        except Exception as e:  # noqa: BLE001
            out.append(Check(f"py.{mod}", f"Python 依赖 {mod}", MISSING, f"{why}；{type(e).__name__}", "setup",
                             "bash scripts/e2e-setup.sh", ["l3"] if extra else ["l1"]))
    return out


def check_tools() -> list[Check]:
    out = []
    for tool, why in [("cargo", "构建测试 app"), ("pnpm", "构建前端"), ("codesign", "签名"), ("security", "查签名身份"), ("uv", "装 Python 依赖")]:
        p = shutil.which(tool)
        out.append(Check(f"tool.{tool}", f"命令 {tool}", OK if p else MISSING, p or why, "setup" if not p else "info",
                         f"安装 {tool} 后重试（见 CONTRIBUTING.md「环境要求」）" if not p else "", ["build"]))
    return out


def check_disk(min_gb: float = 5.0) -> Check:
    base = paths.CACHE if paths.CACHE.exists() else paths.REPO
    free = shutil.disk_usage(base).free / 1e9
    return Check("disk", "磁盘剩余空间", OK if free >= min_gb else WARN, f"{free:.1f} GB 可用（建议 ≥ {min_gb:.0f} GB）", "user" if free < min_gb else "info",
                 "清理磁盘（不要手删 .cache；可跑 bash scripts/clean-build.sh）" if free < min_gb else "", ["build"])


# ───────────── 虚拟设备 ─────────────

def list_devices() -> list[dict] | None:
    try:
        import sounddevice as sd
        return list(sd.query_devices())
    except Exception:  # noqa: BLE001
        return None


def check_virtual_devices() -> list[Check]:
    devs = list_devices()
    names = [d["name"] for d in devs] if devs is not None else []

    def has(sub: str) -> bool:
        return any(sub in n for n in names)

    out = []
    bh2_installed = (HAL / "BlackHole2ch.driver").exists()
    if devs is None:
        # 枚举不可用（缺 sounddevice）：不能据此断言驱动有没有问题，先补依赖
        out.append(Check("dev.blackhole2", "BlackHole 2ch", WARN, "无法枚举音频设备（缺 sounddevice）；驱动文件" + ("已存在" if bh2_installed else "未找到"),
                         "setup", "bash scripts/e2e-setup.sh", ["l3"]))
    elif has("BlackHole 2ch"):
        out.append(Check("dev.blackhole2", "BlackHole 2ch（送出到会议的虚拟麦；录回口）", OK, "设备可见", "info", "", ["l3"]))
    elif bh2_installed:
        out.append(Check("dev.blackhole2", "BlackHole 2ch", WARN, "驱动已装但设备不可见（刚装需重启 coreaudiod 或重启 Mac），或 sounddevice 不可用", "user",
                         "重启 Mac（或在“活动监视器”重启 coreaudiod）后再跑；装驱动本身需管理员密码，由你本人操作", ["l3"]))
    else:
        out.append(Check("dev.blackhole2", "BlackHole 2ch", MISSING, "未安装", "user",
                         "安装 BlackHole 2ch（本地已缓存 .cache/models/BlackHole2ch-0.7.1.pkg，或 brew install blackhole-2ch；需管理员密码，由你本人输入）", ["l3"]))
    # 被测 app 的虚拟麦写入端写死 BlackHole 2ch（crates/platform-macos/src/vmic_logic.rs）；下面两个只是可选/备用路径。
    out.append(Check("dev.blackhole16", "BlackHole 16ch（P2：真实“我的麦克风”回路，可选）", OK if has("BlackHole 16ch") else WARN,
                     "设备可见" if has("BlackHole 16ch") else "未见；P1 用 H3（wav 代替麦克风）降级，报告会标注“未覆盖 CoreAudio 麦克风采集”",
                     "info", "", ["l3:p2"]))
    out.append(Check("dev.zoomaudio", "ZoomAudioDevice（备用，不是本 app 的送出口）", OK if has("ZoomAudioDevice") else WARN,
                     "设备可见；本 app 的送出口固定为 BlackHole 2ch，不走它" if has("ZoomAudioDevice") else "未见（可选）", "info"))
    # M1/M2：“对方说话”由宿主进程播放到任一非 BlackHole 输出设备（tap 抓系统声音）；没有就没法造对方语音。
    peer = None
    if devs is not None:
        peer = next((d["name"] for d in devs if d["max_output_channels"] > 0 and "BlackHole" not in d["name"]), None)
    out.append(Check("dev.peeroutput", "对方语音的播放设备（任一非 BlackHole 输出；M1/M2 用）", OK if peer or devs is None else MISSING,
                     peer or ("无法枚举（缺 sounddevice）" if devs is None else "只有 BlackHole 输出，没有可播放对方语音的设备"),
                     "info" if peer or devs is None else "user", "" if peer or devs is None else "接上耳机/确认系统输出设备可见后重试", ["l3:m1", "l3:m2"]))
    if devs is None:
        out.append(Check("dev.enum", "音频设备枚举（sounddevice）", MISSING, "sounddevice 不可用", "setup", "bash scripts/e2e-setup.sh", ["l3"]))
    return out


# ───────────── e2e L4（真实外联层，默认关闭） ─────────────

def check_l4(probe: bool = False) -> list[Check]:
    """L4 预检：ADC、Gemini 项目/区域、magpie、BlackHole 2ch/输出设备。

    `probe=False` 时完全不联网（供 L1 单测/骨架使用）；`probe=True` 只向回环地址发一次
    `GET {magpie}/models`（2 秒超时）。所有缺项 owner 都是 `info`，只让对应用例 SKIP，
    不改变 doctor 退出码，也不判 ERROR。
    """
    out: list[Check] = []
    adc = l4.ADC_PATH
    project, project_src = l4.gemini_project()
    location, location_src = l4.gemini_location()
    adc_action = "gcloud auth application-default login（由你本人操作；agent 不执行）"
    if adc.is_file():
        try:
            json.loads(adc.read_text())
            adc_ok = True
        except (OSError, json.JSONDecodeError):
            adc_ok = False
        out.append(Check("l4.adc", "e2e L4 ADC 凭据（Gemini 真实外联；可能计费）",
                         OK if adc_ok else WARN,
                         str(adc) if adc_ok else f"{adc} 读不出 JSON；C1/C2 会 SKIP",
                         "info", "" if adc_ok else "重新执行 gcloud auth application-default login（由你本人操作；agent 不执行）",
                         ["l4:c1", "l4:c2"]))
        issues = []
        if not project.strip():
            issues.append("项目为空")
        if location != "global":
            issues.append(f"区域 {location} 不受支持（Gemini Live 仅 global）")
        if not adc_ok:
            issues.append("ADC 文件不可解析")
        detail = f"项目 {project or '（空）'}（{project_src}）｜区域 {location}（{location_src}）"
        if issues:
            detail += "；" + "、".join(issues) + " → C1/C2 会 SKIP"
        out.append(Check("l4.gemini", "e2e L4 Gemini 项目/区域", OK if not issues else WARN, detail, "info",
                         "" if not issues else "修正 ADC / 项目 / 区域后重跑（C1/C2 会 SKIP，不判 ERROR）",
                         ["l4:c1", "l4:c2"]))
    else:
        out.append(Check("l4.adc", "e2e L4 ADC 凭据（Gemini 真实外联；可能计费）", MISSING,
                         f"{adc} 不存在；C1/C2 会 SKIP", "info", adc_action, ["l4:c1", "l4:c2"]))
        out.append(Check("l4.gemini", "e2e L4 Gemini 项目/区域", MISSING,
                         f"缺 ADC，项目/区域无法验证（默认 {project} / {location}）；C1/C2 会 SKIP", "info",
                         adc_action, ["l4:c1", "l4:c2"]))
    base = l4.magpie_base_url()
    if not l4.is_loopback_url(base):
        out.append(Check("l4.magpie", "e2e L4 magpie（本机文本 LLM，OpenAI 兼容）", MISSING,
                         "端点不是回环地址（只允许 127.0.0.1/localhost）；C3 会 SKIP", "info",
                         f"把 PTT_E2E_MAGPIE_BASE_URL 改回 {l4.MAGPIE_BASE_URL_DEFAULT}", ["l4:c3"]))
    elif probe:
        ok, detail = l4.probe_magpie(base)
        out.append(Check("l4.magpie", "e2e L4 magpie（本机文本 LLM，OpenAI 兼容）", OK if ok else WARN,
                         detail if ok else f"SKIP：{detail}", "info",
                         "" if ok else "启动本机 magpie（opencode）或设置 PTT_E2E_MAGPIE_BASE_URL", ["l4:c3"]))
    else:
        out.append(Check("l4.magpie", "e2e L4 magpie（本机文本 LLM，OpenAI 兼容）", WARN,
                         f"未探测（只读名单不联网）；默认 {base}（模型 {l4.magpie_model()}）", "info", "",
                         ["l4:c3"]))
    devs = list_devices()
    names = [d["name"] for d in devs] if devs is not None else []
    has_bh2 = any("BlackHole 2ch" in n for n in names)
    out.append(Check("l4.dev.blackhole2", "e2e L4 录回设备 BlackHole 2ch（C2 译音录回）",
                     OK if has_bh2 else WARN,
                     "设备可见" if has_bh2 else "SKIP：未见 BlackHole 2ch（C2 将跳过）", "info", "",
                     ["l4:c2"]))
    output = None
    if devs is not None:
        output = next((d["name"] for d in devs
                       if d.get("max_output_channels", 0) > 0 and "BlackHole" not in d["name"]), None)
    out.append(Check("l4.dev.output", "e2e L4 播放设备（非 BlackHole 输出；C1/C3 夹具播放）",
                     OK if output else WARN,
                     output or ("无法枚举设备（缺 sounddevice）" if devs is None
                                else "SKIP：只有 BlackHole 输出（C1/C3 将跳过）"), "info", "",
                     ["l4:c1", "l4:c3"]))
    return out


def l4_blockers(checks: list[Check], needs: tuple[str, ...] = ("l4:c1", "l4:c2", "l4:c3")) -> list[Check]:
    """L4 用例的 SKIP 判据：`required_for` 与 `needs` 相交且非 OK 的项（不判 ERROR）。"""
    return [c for c in checks if c.status != OK and set(c.required_for) & set(needs)]


# ───────────── 系统权限（针对“运行测试的宿主进程”，只读查询） ─────────────

def check_host_permissions() -> list[Check]:
    out = []
    host = host_hint()
    try:
        import AVFoundation
        st = int(AVFoundation.AVCaptureDevice.authorizationStatusForMediaType_("soun"))
        names = {0: "尚未询问", 1: "受限", 2: "已拒绝", 3: "已授权"}
        out.append(Check("perm.host.mic", "麦克风（宿主进程，用于从 BlackHole 录回）", OK if st == 3 else MISSING, names.get(st, str(st)), "user" if st != 3 else "info",
                         f"系统设置 › 隐私与安全性 › 麦克风 → 打开 {host} 的开关" if st != 3 else "", ["l3"]))
    except Exception as e:  # noqa: BLE001
        out.append(Check("perm.host.mic", "麦克风（宿主进程）", WARN, f"无法查询：{type(e).__name__}", "info", "", ["l3"]))
    try:
        import Quartz
        ok = bool(Quartz.CGPreflightScreenCaptureAccess())
        out.append(Check("perm.host.screen", "屏幕与系统音频录制（宿主进程，仅 L3 截取诊断用；P1 不需要）", OK if ok else WARN, "已授权" if ok else "未授权（P1 不影响）", "info", "", ["l3:p3"]))
    except Exception:  # noqa: BLE001
        pass
    # M1/M2 依赖被测 app 自己的 tap 权限；TCC 无法对别的 app 静默查询，只能给一次性授权指引（运行时没字幕即未授权）。
    # 状态必须是 UNKNOWN（E-15）：写死 OK 会让 doctor 永远显示“已就绪”，而实际授权与否只能运行时才知道。
    out.append(Check("perm.app.sysaudio", "被测 app 的“屏幕与系统音频录制”授权（M1/M2 必需；无法静默查询）", UNKNOWN,
                     "无法静默查询（TCC 不允许）；运行时首次需要：系统设置 › 隐私与安全性 › 屏幕与系统音频录制 → 打开 同传箱E2E；"
                     "未授权时 M1/M2 收不到字幕（用例会直接报这一项）",
                     "user", "系统设置 › 隐私与安全性 › 屏幕与系统音频录制 → 打开 同传箱E2E", ["l3:m1", "l3:m2"]))
    try:
        import ctypes
        lib = ctypes.CDLL("/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices")
        lib.AXIsProcessTrusted.restype = ctypes.c_bool
        trusted = bool(lib.AXIsProcessTrusted())
        out.append(Check("perm.host.ax", "辅助功能（宿主进程，仅 --real-input 的 CGEvent 用例；P1 不需要）", OK if trusted else WARN,
                         "已授权" if trusted else "未授权：@real_input 用例将标“未验证”", "info",
                         f"（P2 起需要）系统设置 › 隐私与安全性 › 辅助功能 → 打开 {host}" if not trusted else "", ["l3:real_input"]))
    except Exception:  # noqa: BLE001
        pass
    return out


# ───────────── 被测 app ─────────────

def check_app() -> list[Check]:
    out = []
    app = paths.APP_BUNDLE
    if not app.exists():
        return [Check("app.bundle", f"被测 app {paths.APP_NAME}", MISSING, f"{app} 不存在", "setup", "bash scripts/e2e-setup.sh", ["l3"])]
    out.append(Check("app.bundle", f"被测 app {paths.APP_NAME}", OK, str(app), "info", "", ["l3"]))
    try:
        info = plistlib.loads((app / "Contents" / "Info.plist").read_bytes())
        ident = info.get("CFBundleIdentifier")
        out.append(Check("app.identifier", "独立 bundle identifier（数据与授权与已装 app 隔离）", OK if ident == paths.BUNDLE_ID else MISSING,
                         str(ident), "setup" if ident != paths.BUNDLE_ID else "info", "bash scripts/e2e-setup.sh --rebuild" if ident != paths.BUNDLE_ID else "", ["l3"]))
        exe = app / "Contents" / "MacOS" / str(info.get("CFBundleExecutable"))
        blob = exe.read_bytes() if exe.exists() else b""
        out.append(Check("app.hooks", "被测 app 含 e2e-hooks（H1–H4）", OK if b"PTT_E2E_SINK" in blob else MISSING,
                         "二进制含钩子环境变量名" if b"PTT_E2E_SINK" in blob else "二进制不含钩子（不是 e2e 构建）", "setup" if b"PTT_E2E_SINK" not in blob else "info",
                         "bash scripts/e2e-setup.sh --rebuild" if b"PTT_E2E_SINK" not in blob else "", ["l3"]))
    except Exception as e:  # noqa: BLE001
        out.append(Check("app.identifier", "读取被测 app Info.plist", MISSING, str(e), "setup", "bash scripts/e2e-setup.sh --rebuild", ["l3"]))
    rc, txt = _run(["codesign", "--verify", "--deep", "--strict", str(app)])
    out.append(Check("app.signature", "被测 app 签名有效（固定本地证书，重编译后授权不失效）", OK if rc == 0 else MISSING, "" if rc == 0 else txt[-160:],
                     "setup" if rc != 0 else "info", "bash scripts/e2e-setup.sh --rebuild" if rc != 0 else "", ["l3"]))
    rc, txt = _run(["pgrep", "-f", f"{paths.APP_NAME}.app/Contents/MacOS"])
    out.append(Check("app.running", "没有残留的被测 app 进程（单实例锁）", OK if rc != 0 else WARN, "" if rc != 0 else f"进程仍在：pid {txt.split()[0]}",
                     "user" if rc == 0 else "info", f"退出“{paths.APP_NAME}”（菜单栏图标 › 退出），或让 e2e.sh 重试" if rc == 0 else "", ["l3"]))
    return out


# 只给“这项在 e2e 里干什么”的说明，不参与分类（计划成员一律来自 spec/models-manifest.json 的 profiles）。
_MODEL_HINTS = {
    "vad": "旁听 VAD",
    "asr": "旁听定稿识别（SenseVoice）",
    "asr_stream": "旁听流式草稿 + 录回音频转写（e2e 转写用）",
    "punct": "标点恢复",
    "spk_embed": "说话人区分",
    "tts_melo": "中文朗读槽（默认）",
    "tts_vctk": "英文朗读槽（默认）",
    "tts_fixed": "Kokoro：R2 差分基线；缺失时 R2 跳过基线、仍验证可用性",
}
_MODEL_REQUIRED_FOR = {"asr_stream": ["l3:transcribe"], "tts_fixed": ["l3:r2"]}


def check_assets() -> list[Check]:
    out = []
    g = paths.GOLDEN / "m3a_zh_request.wav"
    out.append(Check("asset.golden", "M3-a 测试音频（tests/audio-golden/m3a_zh_request.wav，已入 git）", OK if g.exists() else MISSING, str(g), "setup" if not g.exists() else "info",
                     "git checkout -- tests/audio-golden" if not g.exists() else "", ["l3"]))
    # 计划分类唯一真源：spec/models-manifest.json 的 profiles（都要核对 marker_files）。
    # 最小包成员缺失 → L3 硬阻塞（见 l3_blockers）；推荐包独有/按需模型缺失 → 只提示，
    # 依赖它的用例自己 SKIP。
    for m in models.all_models():
        installed = models.is_installed(m)
        p = models.install_path(m)
        hint = _MODEL_HINTS.get(m.id, "")
        in_minimal = models.in_profile(m.id, models.PROFILE_MINIMAL)
        in_recommended = models.in_profile(m.id, models.PROFILE_RECOMMENDED)
        label = "最小包必需" if in_minimal else ("推荐包" if in_recommended else "按需")
        title = f"{label}模型 {m.id}" + (f"（{hint}）" if hint else "")
        status = OK if installed else (MISSING if in_minimal else WARN)
        owner = "setup" if (in_minimal and not installed) else "info"
        if installed:
            action = ""
        elif in_minimal:
            action = f"bash scripts/fetch-models.sh（联网下载；最小包必需模型 {m.id} 缺失时旁听/发言链路不完整）"
        elif in_recommended:
            action = f"按需：bash scripts/fetch-models.sh --only {m.id}（推荐包成员；最小包缺失时依赖它的用例会 SKIP）"
        else:
            action = f"按需：bash scripts/fetch-models.sh --only {m.id}（不在最小/推荐计划内；依赖它的用例会 SKIP）"
        required_for = _MODEL_REQUIRED_FOR.get(m.id, ["l3"] if in_minimal else [])
        out.append(Check(f"asset.model.{m.id}", title, status, str(p), owner, action, required_for))
    return out


def _configured_signing_sha() -> str:
    sha = os.environ.get("PTT_SIGN_SHA1", "").strip()
    if sha:
        return sha
    try:
        return (paths.REPO / ".secrets" / "signing" / "cert-sha1.txt").read_text(encoding="utf-8").strip()
    except OSError:
        return ""


def check_signing_identity() -> Check:
    sha = _configured_signing_sha()
    rc, txt = _run(["security", "find-identity", "-p", "codesigning"])
    ok = bool(sha) and rc == 0 and sha.replace(" ", "").lower() in txt.replace(" ", "").lower()
    detail = sha if ok else ("未配置 PTT_SIGN_SHA1，且 .secrets/signing/cert-sha1.txt 不存在" if not sha else "钥匙串里没有该证书")
    action = "bash scripts/make-signing-cert.sh --apply（会询问钥匙串口令，由你本人输入），或设置 PTT_SIGN_SHA1=<证书 SHA-1>" if not ok else ""
    return Check("sign.identity", "本地稳定签名身份 TongChuanXiang Local Sign", OK if ok else MISSING, detail, "user" if not ok else "info",
                 action, ["build"])


def run_all(deep: bool = False) -> list[Check]:  # noqa: ARG001 - deep 预留给 --launch
    checks: list[Check] = []
    checks += check_python_deps()
    checks += check_tools()
    checks.append(check_disk())
    checks.append(check_signing_identity())
    checks += check_virtual_devices()
    checks += check_host_permissions()
    checks += check_assets()
    checks += check_app()
    return checks


def l3_blockers(checks: list[Check] | None = None) -> list[Check]:
    """L3 能否执行：返回阻塞项（status 非 ok 且 id 在必需集合内）。

    必需集合 = 基础设施 + **最小包计划成员**（`profiles.minimal`）；推荐包独有/按需模型
    缺失不阻塞整层 L3，由依赖它的用例自己 SKIP（干净的最小包也能跑旁听 L3）。
    """
    checks = checks if checks is not None else run_all()
    # 硬阻塞只含基础设施 + 最小包计划成员；推荐包独有/按需模型缺失不阻塞整层 L3。
    need = {"dev.blackhole2", "perm.host.mic", "app.bundle", "app.hooks", "app.signature", "asset.golden",
            "py.sounddevice", "py.sherpa_onnx", "py.soundfile", "py.numpy", "py.rapidfuzz"}
    need |= {f"asset.model.{m.id}" for m in models.minimal_models()}
    return [c for c in checks if c.id in need and c.status != OK]


def user_actions(checks: list[Check]) -> list[Check]:
    return [c for c in checks if c.owner == "user" and c.status != OK and c.action]


def doctor_exit_code(checks: list[Check]) -> int:
    """0 = 没有可立即处理的缺项；2 = 需要用户/安装步骤。

    UNKNOWN（无法静默确认的项，如被测 app 的 TCC 授权）只提示、不阻塞：否则 doctor 永远退 2，
    和实际可跑状态脱节（E-15）。
    """
    if any(c.owner == "setup" and c.status != OK for c in checks):
        return 2
    if any(c.owner == "user" and c.status not in (OK, UNKNOWN) and c.action for c in checks):
        return 2
    return 0


def render_text(checks: list[Check]) -> str:
    sym = {OK: "[ok]  ", MISSING: "[缺]  ", WARN: "[注意]", UNKNOWN: "[未知]"}
    lines = ["e2e 环境预检（只读；不改系统设置、不触发弹窗）", ""]
    l4_checks = [c for c in checks if c.id.startswith("l4.")]
    for c in checks:
        if c.id.startswith("l4."):
            continue
        lines.append(f"{sym[c.status]} {c.title}" + (f" — {c.detail}" if c.detail else ""))
    setup = [c for c in checks if c.owner == "setup" and c.status != OK]
    users = [c for c in user_actions(checks) if c.status != UNKNOWN]
    unknown = [c for c in user_actions(checks) if c.status == UNKNOWN]
    lines.append("")
    if setup:
        lines.append("可自动补齐（不需要你）：bash scripts/e2e-setup.sh")
    if users:
        lines += ["", "你只需要做这几项（一次性）："]
        for i, c in enumerate(users, 1):
            lines.append(f"  {i}. {c.title}：{c.action}")
    if unknown:
        lines += ["", "无法预检、只能运行时确认（不阻塞预检）："]
        for i, c in enumerate(unknown, 1):
            lines.append(f"  {i}. {c.title}：{c.action}")
    if l4_checks:
        lines += ["", "e2e L4（真实外联层，默认关闭；缺项只让对应用例 SKIP，不影响 L1/L2/L3 与 doctor 退出码）："]
        for c in l4_checks:
            extra = f"（{c.action}）" if c.action else ""
            lines.append(f"  {sym[c.status]} {c.title}" + (f" — {c.detail}" if c.detail else "") + extra)
    if not setup and not users and not unknown:
        lines.append("全部就绪：可以跑 bash scripts/e2e.sh" + ("；e2e L4 见上" if l4_checks else ""))
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    argv = argv if argv is not None else sys.argv[1:]
    # e2e-doctor 是唯一需要联网预检的入口：只向回环 magpie 发一次 GET；pytest/L1 默认不探测。
    checks = run_all() + check_l4(probe=True)
    if "--json" in argv:
        print(json.dumps([asdict(c) for c in checks], ensure_ascii=False, indent=1))
    else:
        print(render_text(checks))
    return doctor_exit_code(checks)


if __name__ == "__main__":
    raise SystemExit(main())
