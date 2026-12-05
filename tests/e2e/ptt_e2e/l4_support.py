"""e2e L4（真实外联层）共享支持：配置种子、预检、事件等待、usage 只读、语言检查。

C1/C2/C3 共用这一份，避免三条用例各写一套端点/项目/设备/等待逻辑；不新增依赖，不另起驱动。
铁律：这里不打印/落盘 URL、Key、响应体或字幕全文；只处理计数、判定与代号。
"""

from __future__ import annotations

import json
import os
import re
import shutil
import sqlite3
import time
from pathlib import Path

import pytest

from . import env_check, l4, metrics, models, paths
from .app_driver import DATA_DIR, SCHEMA_VERSION
from .audio_io import (
    NO_PEER_OUTPUT_SKIP,
    PEER_OUT_ENV,
    choose_peer_output,
    default_output_index,
    play,
    read_wav,
    resample,
)
from .events import payload

STARTUP_SETTLE_S = 0.5  # 与 L3 一致：采集刚开时留一点抖动余量
M3A = json.loads((paths.GOLDEN / "m3a_zh_request.json").read_text())
M3A_WAV = paths.GOLDEN / "m3a_zh_request.wav"
M3A_SRC = str(M3A["text"])
M3A_DST = str(M3A["stub_translation"])  # 只作相似度参考；真实译文由外部服务返回


# ───────────── 预检与 SKIP ─────────────

def l4_live_checks(probe: bool = False) -> list[env_check.Check]:
    """全量环境检查 + L4 五项；`probe=True` 只向回环 magpie 发一次 GET（C3 用）。"""
    return env_check.run_all() + env_check.check_l4(probe=probe)


def require_l4(case, *, needs: tuple[str, ...], probe: bool = False,
               need_models: bool = False, need_host_mic: bool = False) -> None:  # noqa: ANN001
    """缺任何一项 → SKIP（= 未验证）并把缺项与用户动作写进报告；不判 ERROR。"""
    checks = l4_live_checks(probe=probe)
    common = {"app.bundle", "app.hooks", "app.signature", "asset.golden",
              "py.numpy", "py.soundfile", "py.sounddevice"}
    blockers = [c for c in checks if c.id in common and c.status != env_check.OK]
    blockers += env_check.l4_blockers(checks, needs)
    if need_models:
        required = {f"asset.model.{m.id}" for m in models.minimal_models()}
        blockers += [c for c in checks if c.id in required and c.status != env_check.OK]
    if need_host_mic:
        blockers += [c for c in checks if c.id == "perm.host.mic" and c.status != env_check.OK]
    if blockers:
        case.skip_reasons = [
            f"{b.title}：{b.detail}" + (f"（{b.action}）" if b.action else "") for b in blockers
        ]
        pytest.skip("e2e L4 缺条件（需用户授权/设备/构建后验证）：" + "；".join(b.title for b in blockers))


def app_permission(drv, perm: str = "system_audio") -> str:  # noqa: ANN001
    """查被测 app 自己的系统权限，**只返回状态，不在这里 SKIP**。

    e2e 身份的 TCC 私有预检可能误报 denied（N-1346：预检 denied 时实际 tap 仍可用），
    所以 denied 不能推出「一定收不到音频」。是否 SKIP 由等待音频超时后的调用方按
    `skip_if_no_audio` 归因（收到音频就按真实断言判，没收到再看预检状态）。
    构建过旧、没有 `perm_state` 动作时返回 `"unsupported"`。
    """
    try:
        return str(drv.action_data("perm_state", perm=perm).get("state") or "")
    except RuntimeError:
        return "unsupported"


def skip_if_no_audio(state: str, what: str, perm: str = "system_audio") -> None:
    """等待音频超时后的归因：预检不是 granted → SKIP；granted → 什么都不做，交给调用方判 FAIL。

    预检误报（N-1346）意味着 denied/unknown/unsupported 时无法把「没收到音频」归因到
    权限或外部原因，按未验证记 SKIP，不判 FAIL。
    """
    if state != "granted":
        pytest.skip(
            f"{what} 未收到音频，且被测 app 的 {perm} 预检为 {state or 'unknown'}；"
            "无法区分权限与外部原因（e2e 身份预检可能误报，见 N-1346）"
        )


# ───────────── 配置种子（只写 e2e 隔离数据目录） ─────────────

def gemini_cloud_section() -> dict:
    """`link.cloud`：真实 ADC + 首次告知已确认；不静默回本地。"""
    project, _ = l4.gemini_project()
    location, _ = l4.gemini_location()
    return {
        "provider": "gemini",
        "fallback_local": False,
        "consent": {"gemini": True},
        "gemini": {
            "mode": "translate",  # v1 只覆盖已实测的 translate 路径（全矩阵 out of scope）
            "auth": "adc",
            "project": project,
            "location": location,
            "target_language": "",  # 空 = 按方向取 lang.mine / lang.peer
        },
    }


def _base_config() -> dict:
    """与 L3 同口径的种子：向导完成、发言默认关、旁听默认关；按用例覆盖。"""
    return {
        "schema_version": SCHEMA_VERSION,
        "onboarding": {"step": 6, "done": True},
        "run": {"enabled": True},
        "listen": {"enabled": False, "output": "subtitle", "voice": False},
        "speak": {"mode": "off", "trigger": "hold", "confirm": True, "confirm_timeout_s": None,
                  "output": "voice", "passthrough": "off", "self_monitor": False},
        "lang": {"mine": "en", "peer": "zh"},
        "subtitle": {"enabled": True},
        "link": {"listen": {"scheme": "local"}, "speak": {"scheme": "local"},
                 "cloud": gemini_cloud_section()},
    }


def c1_config() -> dict:
    """C1：旁听走云端，发言不介入；应用语言 en，对方 zh（夹具中文 → 英文字幕）。"""
    cfg = _base_config()
    cfg["listen"] = {"enabled": True, "output": "subtitle", "voice": False}
    cfg["link"]["listen"]["scheme"] = "cloud"
    return cfg


def c2_config() -> dict:
    """C2：发言走云端 live（按住 + 确认），旁听关；我说 zh → 对方 en。

    方向：Speak 的目标语言取 `lang.peer`（`composition/cloud.rs::live_config`），
    `mine=zh` / `peer=en` 才得到英文字幕与译音。live 模式必须显式给 `model`（否则
    `LiveModelRequired`），模型名从 Rust 的 `DEFAULT_LIVE_MODEL` 读取。
    """
    cfg = _base_config()
    cfg["lang"] = {"mine": "zh", "peer": "en"}
    cfg["speak"] = {"mode": "hold", "trigger": "hold", "confirm": True, "confirm_timeout_s": None,
                    "output": "voice", "passthrough": "off", "self_monitor": False}
    cfg["link"]["speak"]["scheme"] = "cloud"
    gemini = cfg["link"]["cloud"]["gemini"]
    gemini["mode"] = "live"  # 票 03 要求 live；C1 保持 translate
    model = gemini_live_model()
    if model == "unknown":
        raise RuntimeError("读不到 crates/link/src/protocol.rs 的 DEFAULT_LIVE_MODEL（live 模式必须显式模型）")
    gemini["model"] = model
    return cfg


def c3_config() -> dict:
    """C3：本地旁听 + 真实文本 LLM（本机 magpie，OpenAI 兼容）；不装 H4 桩。"""
    cfg = _base_config()
    cfg["listen"] = {"enabled": True, "output": "subtitle", "voice": False}
    cfg["llm"] = {
        "backends": {
            "magpie": {
                "kind": "openai_compat",
                "base_url": l4.magpie_base_url(),
                "model": l4.magpie_model(),
                "api_key": l4.MAGPIE_API_KEY,  # 固定占位串，不是凭据；不进日志/报告
            }
        },
        "tasks": {
            "translate": {"mode": "cloud", "primary": "magpie", "fallback": None},
            # schema 默认 background.enabled=true 且 primary="deepseek"；这里只注册 magpie，
            # 若保留 background 任务，整条路由会因找不到 deepseek 判非法（UnknownBackend），
            # 翻译完全不可用。C3 只测翻译，显式关掉背景任务（minutes 默认就关）。
            "background": {"enabled": False},
        },
    }
    return cfg


# ───────────── 播放与事件 ─────────────

def peer_output(case) -> int:  # noqa: ANN001
    """“对方说话”的输出设备：PTT_E2E_PEER_OUT > 系统默认输出 > 回退（均排除 BlackHole）。"""
    import sounddevice as sd

    choice = choose_peer_output(sd.query_devices(), default_output_index(), os.environ.get(PEER_OUT_ENV))
    if choice is None:
        pytest.skip(NO_PEER_OUTPUT_SKIP)
    case.notes.append(f"对方语音播放设备：{choice.name}（来源：{choice.source}）")
    case.notes.extend(choice.notes)
    return choice.index


def play_fixture(dev: int) -> None:
    x, sr = read_wav(M3A_WAV)
    play(resample(x, sr, 48_000), 48_000, dev)


def listen_subs(log) -> list[dict]:  # noqa: ANN001
    return [e for e in log.events if e["event"] == "subtitle_final" and payload(e).get("chain") == "listen"]


def wait_listen_subs(drv, n: int, timeout: float = 120.0) -> list[dict]:  # noqa: ANN001
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        subs = listen_subs(drv.log)
        if len(subs) >= n:
            return subs
        time.sleep(0.1)
    subs = listen_subs(drv.log)
    raise TimeoutError(
        f"{timeout:.0f}s 内只收到 {len(subs)}/{n} 条旁听字幕；事件：{events_summary(drv.log)}"
    )


def translation_of(log, sub: dict):  # noqa: ANN001
    p = payload(sub)
    if p.get("translated") is not None:
        return p["translated"]
    for e in log.events:
        q = payload(e)
        if (e["event"] == "subtitle_patch" and q.get("utt_id") == p.get("utt_id")
                and q.get("field") == "translated"):
            return q.get("text")
    return None


def wait_translations(drv, subs: list[dict], timeout: float = 30.0) -> None:  # noqa: ANN001
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if all(translation_of(drv.log, s) is not None for s in subs):
            return
        time.sleep(0.1)


def link_states(log, direction: str | None = None) -> list[dict]:  # noqa: ANN001
    """全部 `link_state` 快照，**不按 scheme 过滤**。

    `cloud_link_states()` 只剩云端腿；若拿它断言「没有回本地」会恒真（空断言）。
    """
    out = []
    for e in log.events:
        if e["event"] != "link_state":
            continue
        p = payload(e)
        if direction is None or p.get("direction") == direction:
            out.append(p)
    return out


def cloud_link_states(log, direction: str | None = None) -> list[dict]:  # noqa: ANN001
    return [p for p in link_states(log, direction) if p.get("scheme") == "cloud"]


def wait_link_live(drv, direction: str, timeout: float = 90.0) -> dict:  # noqa: ANN001
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        for p in cloud_link_states(drv.log, direction):
            if p.get("phase") == "live":
                return p
        time.sleep(0.1)
    raise TimeoutError(
        f"{timeout:.0f}s 内云端腿（{direction}）没有进入 live；事件：{events_summary(drv.log)}"
    )


def degraded_events(log) -> list[dict]:  # noqa: ANN001
    return [payload(e) for e in log.events if e["event"] == "degraded"]


def external_reason(log) -> str | None:  # noqa: ANN001
    """外部不可用的最小事实（只含 E_LINK_* 代号/phase，不含文本）；没有则 None。"""
    degraded = degraded_events(log)
    if degraded:
        last = degraded[-1]
        return f"{last.get('code')}" + (f" {last.get('detail')}" if last.get("detail") else "")
    for p in reversed(cloud_link_states(log)):
        if p.get("phase") in ("degraded", "reconnecting") and p.get("error"):
            return f"{p['error']}（phase={p.get('phase')}）"
    return None


def skip_if_external(log, what: str) -> None:  # noqa: ANN001
    reason = external_reason(log)
    if reason:
        pytest.skip(f"{what}：外部不可用（{reason}）；按 spec 记 SKIP，不判 FAIL")


def events_summary(log) -> str:  # noqa: ANN001
    names: dict[str, int] = {}
    for e in log.events:
        names[e["event"]] = names.get(e["event"], 0) + 1
    return ", ".join(f"{k}×{v}" for k, v in sorted(names.items())) or "无"


def wait_recorded_playback(rec, timeout: float = 120.0, tail_ms: int = 600) -> tuple[float, float]:  # noqa: ANN001
    """等录回出现有声，再等它播完（连续静音 ≥ `tail_ms`）。

    返回 `(首次检测到有声的 monotonic 时刻, 检测到播完的时刻)`。云端发言没有
    `tray_state.on_air` 可用，只能按录回电平判断起止；超时说明云端译音一直没出声。
    """
    end = time.monotonic() + timeout
    first = None
    while time.monotonic() < end:
        a = metrics.analyze(rec.peek(), rec.rate)
        if a.first_active_ms is not None:
            first = first or time.monotonic()
            if a.last_active_ms is not None and a.duration_ms - a.last_active_ms >= tail_ms:
                return first, time.monotonic()
        time.sleep(0.1)
    raise TimeoutError(
        f"{timeout:.0f}s 内没录到“有声→连续静音 {tail_ms}ms”（云端译音可能没出声）"
    )


# ───────────── 用量（只读；app 停止后调用） ─────────────

def wall_ms() -> int:
    return int(time.time() * 1000)


def read_usage_tables(dest_dir: Path, since_ms: int) -> dict[str, list[dict]]:
    """把隔离数据目录的 `session.db`（含 WAL）复制到测试目录后只读汇总本轮 usage。

    - 返回 `{"cloud": [...], "usage": [...]}`；文件/表不存在时对应列表为空（不报错）。
    - 只读计数与后端名，不读取任何文本列；`since_ms` 是 wall-clock 毫秒。
    """
    dest_dir.mkdir(parents=True, exist_ok=True)
    for name in ("session.db", "session.db-wal", "session.db-shm"):
        src = DATA_DIR / name
        if src.exists():
            shutil.copy2(src, dest_dir / name)
    db = dest_dir / "session.db"
    if not db.exists():
        return {"cloud": [], "usage": []}
    con = sqlite3.connect(db)
    try:
        con.row_factory = sqlite3.Row

        def q(sql: str) -> list[dict]:
            try:
                return [dict(r) for r in con.execute(sql, (since_ms,))]
            except sqlite3.Error:
                return []

        cloud = q("SELECT ts,provider,mode,audio_ms,in_tokens,out_tokens FROM cloud_usage WHERE ts >= ?")
        usage = q("SELECT ts,task,backend,in_tokens,out_tokens FROM usage WHERE ts >= ?")
    finally:
        con.close()
    return {"cloud": cloud, "usage": usage}


def _rust_model_const(name: str) -> str:
    """从 Rust 的唯一真源读模型常量（不在 Python 复制第二份）。"""
    try:
        text = (paths.REPO / "crates" / "link" / "src" / "protocol.rs").read_text()
    except OSError:
        return "unknown"
    m = re.search(rf'{name}\s*:\s*&str\s*=\s*"([^"]+)"', text)
    return m.group(1) if m else "unknown"


def gemini_translate_model() -> str:
    """从 Rust 的唯一真源读默认 translate 模型名。"""
    return _rust_model_const("DEFAULT_TRANSLATE_MODEL")


def gemini_live_model() -> str:
    """从 Rust 的唯一真源读推荐 live 模型名；live 仍必须在配置里显式给 model。"""
    return _rust_model_const("DEFAULT_LIVE_MODEL")


# ───────────── 文本判定 ─────────────

_CJK = re.compile(r"[㐀-鿿]")
_LATIN = re.compile(r"[A-Za-z]")


def looks_like_lang(text: str | None, lang: str) -> bool:
    """粗判字幕语言（只用于“目标语言是否正确”，不做语言识别）：en 看拉丁字母为主，zh 看汉字为主。"""
    t = str(text or "")
    cjk, latin = len(_CJK.findall(t)), len(_LATIN.findall(t))
    if lang == "en":
        return latin >= 4 and cjk <= max(2, latin // 4)
    if lang == "zh":
        return cjk >= 2 and latin <= cjk * 3
    return bool(t.strip())


def char_error(reference: str, text: str | None) -> float:
    return metrics.text_error(reference, str(text or ""))
