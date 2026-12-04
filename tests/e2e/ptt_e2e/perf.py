"""每条 L3 用例的性能快照：CPU/内存（优先 `sys_stats`）、事件流流水线延迟、app.log 打点。

数据来源与口径：
- `sys_stats`（`spec/ipc/01-rules-commands-events.md`：1Hz，{cpu_pct,mem_mb}，`PTT_E2E=1` 时由产品发送并已被 H1 收录）：
  收不到时（用例未开 e2e 钩子/事件未落盘/旧构建）本模块如实标 `sys_stats.available=false` 与原因，并退回 `ps` 采样被测进程
  （`source:"ps"`，只取 RSS 与 CPU 时间差）。两条路径口径不同，不可直接比较。
- 流水线延迟只用 H1 事件流的 app 内单调毫秒 `t_ms`（Python 时钟不与它混用）；没有对应事件的分段写入 `uncovered`，
  绝不编造。翻译/ASR 等内部阶段另取 app.log 的 `latency_*` 打点（只含数字，不含文本）。
- 隐私：本模块只产出数值与阶段名，不读也不写任何识别/翻译文本。

判定：`perf.*` 阈值一律 `record_only=True`（性能数据不判失败），见 `tests/e2e/thresholds.toml` 的 `[perf.*]`。
"""

from __future__ import annotations

import re
import subprocess
import threading
import time

from .events import payload

SYS_STATS_REASON = (
    "未收到 sys_stats：产品只在 e2e 钩子开启（PTT_E2E=1）时以 1Hz 发送（spec/ipc/01，H1 已收录）；"
    "本轮事件流没有该事件，改用 ps 采样被测进程（source=ps），与 sys_stats 不可直接对比"
)


# ───────────── 进程采样（sys_stats 不可用时的退路） ─────────────

_TIME = re.compile(r"^(?:(?P<days>\d+)-)?(?:(?P<h>\d+):)?(?P<m>\d+):(?P<s>[\d.]+)$")


def _cpu_seconds(text: str) -> float | None:
    """`ps -o time=` 的 [dd-][hh:]mm:ss.ss → 秒。"""
    m = _TIME.match(text.strip())
    if not m:
        return None
    return (int(m["days"] or 0) * 86400 + int(m["h"] or 0) * 3600
            + int(m["m"]) * 60 + float(m["s"]))


def _read_ps(pid: int) -> tuple[float, float] | None:
    try:
        r = subprocess.run(["ps", "-p", str(pid), "-o", "rss=", "-o", "time="],
                           capture_output=True, text=True, timeout=5)
    except (OSError, subprocess.SubprocessError):
        return None
    parts = r.stdout.split()
    if len(parts) < 2:
        return None
    cpu = _cpu_seconds(" ".join(parts[1:]))
    if cpu is None:
        return None
    return cpu, int(parts[0]) / 1024.0  # rss 单位 KB → MB


class ProcessSampler:
    """后台按 1 Hz 采被测进程的累计 CPU 时间与 RSS；相邻样本差算占用率。

    只在 `sys_stats` 缺失时作为退路；采样结果与 app 无关，不需要产品配合。
    """

    def __init__(self, pid: int, interval_s: float = 1.0):
        self.pid, self.interval_s = pid, interval_s
        self._stop = threading.Event()
        self._thread: threading.Thread | None = None
        self._samples: list[dict] = []

    def start(self) -> "ProcessSampler":
        self._thread = threading.Thread(target=self._run, name="ptt-e2e-ps", daemon=True)
        self._thread.start()
        return self

    def _run(self) -> None:
        prev_t = prev_cpu = None
        while not self._stop.wait(self.interval_s):
            r = _read_ps(self.pid)
            if r is None:
                continue
            cpu, mem = r
            now = time.monotonic()
            if prev_t is not None and now > prev_t:
                self._samples.append({"cpu_pct": max(0.0, (cpu - prev_cpu) / (now - prev_t) * 100.0),
                                      "mem_mb": mem})
            prev_t, prev_cpu = now, cpu

    def stop(self) -> list[dict]:
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout=5)
        return list(self._samples)


# ───────────── 快照 ─────────────

def _stat(values: list[float]) -> dict | None:
    if not values:
        return None
    return {"avg": round(sum(values) / len(values), 2), "peak": round(max(values), 2), "n": len(values)}


def _sys_stats(events: list[dict]) -> list[dict]:
    return [{"t_ms": e["t_ms"], **payload(e)} for e in events if e["event"] == "sys_stats"]


def _first(events: list[dict], name: str, t_ms: float, pred=None) -> dict | None:
    for e in events:
        if e["event"] == name and e["t_ms"] >= t_ms and (pred is None or pred(e)):
            return e
    return None


def _segment(events: list[dict], acks: list[dict], kind: str, end: str, pred=None) -> dict | None:
    vals: list[float] = []
    for a in acks:
        if a["kind"] != kind:
            continue
        e = _first(events, end, a["t_ms"], pred)
        if e is not None:
            vals.append(float(e["t_ms"] - a["t_ms"]))
    if not vals:
        return None
    return {"values": [round(v, 1) for v in vals], "avg_ms": round(sum(vals) / len(vals), 1),
            "peak_ms": round(max(vals), 1), "first_ms": round(vals[0], 1)}


def _on_air(events: list[dict]) -> tuple[list[float], list[float]]:
    """`tray_state.on_air` 边沿：起→止（每次出声的时长）与首个 on_air 起点。"""
    durations: list[float] = []
    starts: list[float] = []
    on_since: float | None = None
    for e in events:
        if e["event"] != "tray_state":
            continue
        state = payload(e).get("on_air")
        if state is True and on_since is None:
            on_since = float(e["t_ms"])
            starts.append(on_since)
        elif state is False and on_since is not None:
            durations.append(float(e["t_ms"]) - on_since)
            on_since = None
    return durations, starts


def _latency(events: list[dict], acks: list[dict]) -> dict:
    lat: dict[str, dict] = {}
    for name, seg in (
        ("press_to_mic_ready_ms", _segment(events, acks, "hold_down", "mic_ready",
                                           lambda e: payload(e).get("ready") is True)),
        ("release_to_speak_draft_ms", _segment(events, acks, "hold_up", "subtitle_draft",
                                               lambda e: payload(e).get("chain") == "speak")),
        ("release_to_confirm_ms", _segment(events, acks, "hold_up", "confirm_request")),
        ("release_to_on_air_ms", _segment(events, acks, "hold_up", "tray_state",
                                          lambda e: payload(e).get("on_air") is True)),
        ("confirm_to_on_air_ms", _segment(events, acks, "confirm_send", "tray_state",
                                          lambda e: payload(e).get("on_air") is True)),
        ("feed_to_on_air_ms", _segment(events, acks, "mic_feed", "tray_state",
                                       lambda e: payload(e).get("on_air") is True)),
    ):
        if seg is not None:
            lat[name] = seg
    durations, starts = _on_air(events)
    if durations:
        lat["on_air_duration_ms"] = {
            "values": [round(v, 1) for v in durations],
            "avg_ms": round(sum(durations) / len(durations), 1),
            "peak_ms": round(max(durations), 1),
            "first_ms": round(durations[0], 1),
            "count": len(durations),
        }
    if starts:
        lat["on_air_starts"] = {"count": len(starts)}
    return lat


def _app_log(app_log_latencies: dict[str, list[float]] | None) -> dict:
    out = {}
    for stage, ms in (app_log_latencies or {}).items():
        if stage.startswith("latency_") and ms:
            out[stage] = {"count": len(ms), "avg_ms": round(sum(ms) / len(ms), 1), "peak_ms": round(max(ms), 1)}
    return out


def snapshot(events: list[dict], *, acks: list[dict] | None = None, proc_samples: list[dict] | None = None,
             app_log_latencies: dict[str, list[float]] | None = None) -> dict:
    """汇总一条用例的性能数据。缺失项为 None 并写明原因，不补零、不编造。"""
    ss = _sys_stats(events)
    proc = proc_samples or []
    snap: dict = {
        "cpu_pct_avg": None, "cpu_pct_peak": None,
        "mem_mb_avg": None, "mem_mb_peak": None,
        "samples": 0, "window_ms": 0, "source": None,
        "sys_stats": {"available": bool(ss), "samples": len(ss)},
        "latency_ms": _latency(events, acks or []),
        "app_log_latency_ms": _app_log(app_log_latencies),
        "uncovered": [
            "sentence_end_to_asr_done_ms：IPC 事件流无句尾/识别完成事件；见 app_log_latency_ms.latency_speak_asr_done",
            "translate_start_to_done_ms：IPC 事件流无翻译开始/完成事件；见 app_log_latency_ms.latency_speak_translate",
        ],
    }
    if ss:
        snap["sys_stats"]["reason"] = None
        cpu = [float(d["cpu_pct"]) for d in ss if d.get("cpu_pct") is not None]
        mem = [float(d["mem_mb"]) for d in ss if d.get("mem_mb") is not None]
        if cpu:
            snap["cpu_pct_avg"] = round(sum(cpu) / len(cpu), 2)
            snap["cpu_pct_peak"] = round(max(cpu), 2)
        if mem:
            snap["mem_mb_avg"] = round(sum(mem) / len(mem), 1)
            snap["mem_mb_peak"] = round(max(mem), 1)
        snap["samples"] = len(ss)
        snap["source"] = "sys_stats"
        if len(ss) > 1:
            snap["window_ms"] = int(ss[-1]["t_ms"] - ss[0]["t_ms"])
    else:
        snap["sys_stats"]["reason"] = SYS_STATS_REASON
        if proc:
            cpu = [s["cpu_pct"] for s in proc]
            mem = [s["mem_mb"] for s in proc]
            snap["cpu_pct_avg"] = round(sum(cpu) / len(cpu), 2)
            snap["cpu_pct_peak"] = round(max(cpu), 2)
            snap["mem_mb_avg"] = round(sum(mem) / len(mem), 1)
            snap["mem_mb_peak"] = round(max(mem), 1)
            snap["samples"] = len(proc)
            snap["window_ms"] = int(len(proc) * 1000)  # 采样间隔 1 s（近似窗长）
            snap["source"] = "ps"
        else:
            snap["sys_stats"]["reason"] += "；本轮也没有 ps 样本"
    return snap


def verdict_values(snap: dict) -> list[tuple[str, float]]:
    """`perf.*` 判定项：只在有实测值时返回（缺数据不算失败）。"""
    keys = ("cpu_pct_avg", "cpu_pct_peak", "mem_mb_avg", "mem_mb_peak")
    return [(f"perf.{k}", snap[k]) for k in keys if snap.get(k) is not None]


def record(case, thresholds, snap: dict) -> dict:  # noqa: ANN001
    """把快照挂到用例结果上，并按 `perf.*` 阈值登记“只记录”判定。返回快照便于调用方取值。"""
    case.performance = snap
    for name, value in verdict_values(snap):
        case.add(thresholds.judge(name, value, record_only=True))
    return snap
