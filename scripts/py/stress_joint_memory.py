#!/usr/bin/env python3
"""票 39 联合内存压测的驱动（独立运行）。

做什么：
1. 启动 e2e 被测 app（模式 B 全自动发言：麦克风 wav → VAD/识别 → 桩翻译 → Kokoro 合成 → BlackHole 2ch）。
2. 按 `--cycle-s` 循环喂 `tests/fixtures/synthetic/zh_*.wav`（各约 3 秒中文）；可选同时经系统输出播放，
   尝试覆盖旁听链（需要被测 app 的系统音频录制授权）。
3. 1 Hz 用 `ps` 采样 app 主进程及其子进程的 RSS/CPU（ASR/Kokoro 都在主进程内；WebKit 等系统辅助进程
   无法可靠归属，未计入）；另取产品自身的 `sys_stats`（主进程 RSS）与 `vm.swapusage`。
4. 每 `--probe-s` 秒发一个 H2 只读动作（`perm_state` / `window_open`）并量回执延迟，
   作为“后端/IPC 是否被拖慢”的代理指标（阈值：>200 ms 记卡顿，>500 ms 判不通过；分辨率 = 事件轮询 20 ms）。
5. 收集降级事件（`tray_state.degraded`、`perf_warning`、`tts_skipped`、`listen_health`、`backlog_level` 等）
   与 app.log 的 `latency_*` 数值打点、`tts_underrun` 计数。

隐私：只读取上述事件名与白名单数值字段；**不读、不写识别/翻译文本**，不读配置里的密钥。
产物：`report.md`、`summary.json`；H1 的 `events.ndjson` 由 app 自身落盘（含文本，仅本地，脚本不复制其内容）。
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import subprocess
import sys
import threading
import time
from copy import deepcopy
from pathlib import Path

from ptt_e2e import paths
from ptt_e2e.app_driver import M4_CONFIG, AppDriver
from ptt_e2e.events import payload

TTS_OUT_NAME = "BlackHole 2ch"
# 桩译文（与 tests/e2e/l3 的 M4 用例同口径）：足够长，让 TTS 有持续负载；不含任何真实内容。
STUB_TRANSLATION = (
    "Please send me the report before tomorrow's meeting starts."
)
WAV_POOL = ["zh_0_A.wav", "zh_1_B.wav", "zh_2_C.wav", "zh_3_A.wav", "zh_4_B.wav", "zh_5_C.wav"]

DEGRADE_EVENTS = {
    "tray_state": ("degraded", "health", "on_air", "speak_mode"),
    "perf_warning": ("kind", "value", "threshold"),
    "tts_skipped": ("reason",),
    "listen_health": ("kind",),
    "backlog_level": ("level",),
    "playback_backlog": (),
    "passthrough_state": ("state",),
    "mute_state": ("muted",),
}
UI_PROBES = ["perm_state", "window_open"]


def now_iso() -> str:
    return time.strftime("%Y-%m-%dT%H:%M:%S%z")


def sysctl(name: str) -> str | None:
    try:
        r = subprocess.run(["sysctl", "-n", name], capture_output=True, text=True, timeout=5)
        return r.stdout.strip() if r.returncode == 0 else None
    except (OSError, subprocess.SubprocessError):
        return None


def swap_usage_mb() -> float | None:
    """`sysctl vm.swapusage` → 已用 MB（形如 `total = 2048.00M  used = 0.00M ...`）。"""
    import re

    raw = sysctl("vm.swapusage")
    if not raw:
        return None
    m = re.search(r"used\s*=\s*([\d.]+)([MG])", raw)
    if not m:
        return None
    v = float(m.group(1))
    return v * 1024.0 if m.group(2) == "G" else v


def phys_mem_mb() -> float:
    raw = sysctl("hw.memsize")
    try:
        return int(raw) / (1 << 20)
    except (TypeError, ValueError):
        return 0.0


def probe_latency(drv: AppDriver, kind: str, timeout: float = 30.0) -> dict:
    """发一个 H2 动作，量“写入控制文件 → 收到 ack”的墙钟延迟（ms）。"""
    extra = {"perm": "microphone"} if kind == "perm_state" else {}
    if kind == "window_open":
        extra = {"label": "main"}
    t0 = time.monotonic()
    try:
        drv.action(kind, timeout=timeout, **extra)
        ms = (time.monotonic() - t0) * 1000.0
        return {"kind": kind, "ms": round(ms, 1), "ok": True}
    except Exception as e:  # noqa: BLE001 - 超时/拒绝都要如实记录
        ms = (time.monotonic() - t0) * 1000.0
        return {"kind": kind, "ms": round(ms, 1), "ok": False, "error": type(e).__name__}


class TreeSampler(threading.Thread):
    """1 Hz 采样目标 app 的进程树 + 辅助进程 RSS/CPU。

    进程归属：app 主进程及其后代；以及命令行里带 bundle id / app 路径的辅助进程
    （Tauri 的 WebView 辅助进程由系统拉起，ppid 不指向 app，但 args 带客户端标识）。
    """

    def __init__(self, pid: int, interval: float = 1.0):
        super().__init__(name="stress-tree-sampler", daemon=True)
        self.pid = pid
        self.interval = interval
        self._stop = threading.Event()
        self.samples: list[dict] = []
        self.error: str | None = None
        # e2e 的 bundle 标识 / 路径，用于认领系统拉起的 WebKit 辅助进程
        self.markers = [paths.BUNDLE_ID, str(paths.APP_BUNDLE)]

    def _snapshot(self) -> dict | None:
        try:
            r = subprocess.run(
                ["ps", "-axo", "pid=,ppid=,rss=,pcpu=,args="],
                capture_output=True, text=True, timeout=10,
            )
        except (OSError, subprocess.SubprocessError) as e:  # noqa: BLE001
            self.error = f"{type(e).__name__}: {e}"
            return None
        rows = []
        for line in r.stdout.splitlines():
            parts = line.split(None, 4)
            if len(parts) < 5:
                continue
            try:
                pid, ppid, rss, pcpu = int(parts[0]), int(parts[1]), int(parts[2]), float(parts[3])
            except ValueError:
                continue
            rows.append((pid, ppid, rss, pcpu, parts[4]))
        by_pid = {r[0]: r for r in rows}
        if self.pid not in by_pid:
            return None
        children: dict[int, list[int]] = {}
        for pid, ppid, *_ in rows:
            children.setdefault(ppid, []).append(pid)
        picked: dict[int, tuple] = {}

        def walk(p: int) -> None:
            r = by_pid.get(p)
            if r is None or p in picked:
                return
            picked[p] = r
            for c in children.get(p, []):
                walk(c)

        walk(self.pid)
        for pid, ppid, rss, pcpu, args in rows:
            if pid not in picked and any(m in args for m in self.markers):
                picked[pid] = (pid, ppid, rss, pcpu, args)
        total_kb = sum(v[2] for v in picked.values())
        total_cpu = sum(v[3] for v in picked.values())
        return {
            "t": round(time.monotonic(), 2),
            "rss_mb": round(total_kb / 1024.0, 1),
            "cpu_pct": round(total_cpu, 1),
            "procs": len(picked),
            "breakdown": {
                Path(v[4].split()[0]).name: round(v[2] / 1024.0, 1) for v in picked.values()
            },
        }

    def run(self) -> None:
        while not self._stop.wait(self.interval):
            s = self._snapshot()
            if s is not None:
                self.samples.append(s)

    def stop(self) -> list[dict]:
        self._stop.set()
        self.join(timeout=5)
        return list(self.samples)


class ListenPlayer(threading.Thread):
    """把夹具循环经系统输出播放，尝试覆盖“系统声音→VAD”旁听链（需要授权）。"""

    def __init__(self, wavs: list[Path]):
        super().__init__(name="stress-listen-play", daemon=True)
        self.wavs = wavs
        self._stop = threading.Event()
        self.played = 0
        self.error: str | None = None
        self.proc: subprocess.Popen | None = None

    def run(self) -> None:
        i = 0
        while not self._stop.is_set():
            wav = self.wavs[i % len(self.wavs)]
            i += 1
            try:
                self.proc = subprocess.Popen(["afplay", str(wav)], stdout=subprocess.DEVNULL,
                                             stderr=subprocess.DEVNULL)
            except OSError as e:  # noqa: BLE001
                self.error = f"{type(e).__name__}: {e}"
                return
            self.played += 1
            try:
                self.proc.wait(timeout=30)
            except subprocess.TimeoutExpired:
                self.proc.kill()
            self._stop.wait(2.0)

    def stop(self) -> None:
        self._stop.set()
        if self.proc is not None and self.proc.poll() is None:
            self.proc.kill()
        self.join(timeout=5)


def whitelist_degrade_events(events: list[dict]) -> list[dict]:
    out = []
    for e in events:
        name = e.get("event")
        keys = DEGRADE_EVENTS.get(name)
        if keys is None:
            continue
        p = payload(e)
        item = {"t_ms": e.get("t_ms"), "event": name}
        for k in keys:
            if k in p:
                item[k] = p[k]
        out.append(item)
    return out


def stat(values: list[float]) -> dict | None:
    if not values:
        return None
    s = sorted(values)
    n = len(s)
    return {
        "count": n,
        "avg": round(sum(s) / n, 1),
        "p50": round(s[n // 2], 1),
        "p95": round(s[min(n - 1, int(n * 0.95))], 1),
        "max": round(s[-1], 1),
    }


def fmt_mb(v: float | None) -> str:
    return "—" if v is None else f"{v:.0f} MB"


def main() -> int:
    ap = argparse.ArgumentParser(description="16GB 联合内存压测驱动（票 39）")
    ap.add_argument("--minutes", type=float, default=30.0)
    ap.add_argument("--cycle-s", type=float, default=15.0)
    ap.add_argument("--probe-s", type=float, default=5.0)
    ap.add_argument("--tier", default="auto", choices=["auto", "A", "B", "C"])
    ap.add_argument("--asr-share", default="auto", choices=["auto", "on", "off"])
    ap.add_argument("--out", default=None)
    ap.add_argument("--listen-play", action="store_true")
    args = ap.parse_args()

    stamp = time.strftime("%Y%m%d-%H%M%S")
    # H1/H2 钩子只接受临时目录或 `.cache/e2e` 下的路径（app 侧安全闸），所以 driver 目录固定放这里；
    # 报告目录可以另给 --out。
    app_root = paths.CACHE / "e2e" / "stress" / stamp
    out_dir = Path(args.out) if args.out else app_root
    out_dir = out_dir.resolve()
    if out_dir.exists() and any(out_dir.iterdir()) and out_dir != app_root.resolve():
        print(f"失败：产物目录已存在且非空，不覆盖：{out_dir}", file=sys.stderr)
        return 2
    out_dir.mkdir(parents=True, exist_ok=True)
    run_dir = app_root / "app"
    run_dir.mkdir(parents=True, exist_ok=True)

    wavs = [paths.SYNTHETIC / n for n in WAV_POOL]
    missing = [str(w) for w in wavs if not w.exists()]
    if missing:
        print(f"失败：缺夹具 {missing}（下一步：bash scripts/gen-fixtures.sh）",
              file=sys.stderr)
        return 2

    cfg = deepcopy(M4_CONFIG)
    cfg.setdefault("devices", {})["tts_out"] = TTS_OUT_NAME
    cfg["perf"] = {
        "tier_override": args.tier,
        "asr_share": args.asr_share,
        "adaptive": True,
    }
    map_file = run_dir / "translate-map.json"
    map_file.write_text(json.dumps({"default": STUB_TRANSLATION}, ensure_ascii=False), encoding="utf-8")

    mem_mb = phys_mem_mb()
    limit_16 = 16 * 1024 * 0.7
    limit_local = mem_mb * 0.7
    load_start = os.getloadavg()
    swap_start = swap_usage_mb()
    started_at = now_iso()
    t_start = time.monotonic()
    deadline = t_start + args.minutes * 60.0

    drv = AppDriver(run_dir, config=cfg, translate_map=map_file, mic_wav="silence",
                    env={"PTT_E2E_TTS_OUT": TTS_OUT_NAME})
    sampler: TreeSampler | None = None
    listener: ListenPlayer | None = None
    probes: list[dict] = []
    feeds = 0
    listen_ready = False
    interrupted = False
    error: str | None = None

    try:
        drv.start(ready_timeout=90)
        sampler = TreeSampler(drv.proc.pid)
        sampler.start()
        if args.listen_play:
            listener = ListenPlayer(wavs)
            listener.start()
        # 给模型装载留出预热窗口（冷启动 RSS 与稳态分开看）
        time.sleep(8.0)
        listen_ready = any(e["event"] == "listen_ready" for e in drv.log.events)
        next_feed = t_start + 8.0
        next_probe = t_start + 8.0
        probe_i = 0
        cycle_i = 0
        while time.monotonic() < deadline:
            now = time.monotonic()
            if now >= next_feed:
                wav = wavs[cycle_i % len(wavs)]
                cycle_i += 1
                try:
                    drv.action("mic_feed", path=str(wav), timeout=30)
                    feeds += 1
                except Exception as e:  # noqa: BLE001
                    error = f"mic_feed 失败：{type(e).__name__}"
                next_feed += args.cycle_s
                if next_feed < now:  # 落后太多时重新对齐，避免爆发式补喂
                    next_feed = now + args.cycle_s
            if now >= next_probe:
                kind = UI_PROBES[probe_i % len(UI_PROBES)]
                probe_i += 1
                probes.append(probe_latency(drv, kind))
                next_probe += args.probe_s
                if next_probe < now:
                    next_probe = now + args.probe_s
            time.sleep(0.2)
    except KeyboardInterrupt:
        interrupted = True
    except Exception as e:  # noqa: BLE001 - 启动失败等也要落报告
        error = f"{type(e).__name__}: {e}"
    finally:
        if listener is not None:
            listener.stop()
        # 收尾前再取一次事件与日志（app 停掉后 H1 不再增长）
        try:
            events = list(drv.log.events)
            latencies = drv.log_latencies()
            underrun = len(drv.log_stage_events("tts_underrun"))
        except Exception:  # noqa: BLE001
            events, latencies, underrun = [], {}, 0
        if sampler is not None:
            samples = sampler.stop()
        else:
            samples = []
        drv.stop()

    duration_s = time.monotonic() - t_start
    load_end = os.getloadavg()
    swap_end = swap_usage_mb()
    # 旁听链可能在预热窗口之后才就绪：以整轮事件为准
    listen_ready = any(e["event"] == "listen_ready" for e in events) or listen_ready

    # ---- 汇总
    rss = [s["rss_mb"] for s in samples]
    cpu = [s["cpu_pct"] for s in samples]
    peak_rss = max(rss) if rss else None
    # 稳态：排除前 10 秒冷启动
    steady = [s["rss_mb"] for s in samples[10:]] or rss
    steady_avg = round(sum(steady) / len(steady), 1) if steady else None
    proc_peak = {}
    for s in samples:
        for name, v in s["breakdown"].items():
            proc_peak[name] = max(proc_peak.get(name, 0.0), v)

    sys_stats_mem = [
        float(payload(e).get("mem_mb", 0)) for e in events if e["event"] == "sys_stats"
    ]
    sys_stats_cpu = [
        float(payload(e).get("cpu_pct", 0)) for e in events if e["event"] == "sys_stats"
    ]

    probe_ms = [p["ms"] for p in probes]
    probe_stats = stat(probe_ms)
    hiccups_200 = sum(1 for x in probe_ms if x > 200)
    hiccups_500 = sum(1 for x in probe_ms if x > 500)

    degrade = whitelist_degrade_events(events)
    degraded_states = [d for d in degrade if d["event"] == "tray_state" and d.get("degraded")]
    perf_warnings = [d for d in degrade if d["event"] == "perf_warning"]
    tts_skips = [d for d in degrade if d["event"] == "tts_skipped"]
    listen_bad = [d for d in degrade if d["event"] == "listen_health" and d.get("kind") not in (None, "ok")]

    latency_stats = {k: stat(v) for k, v in latencies.items() if v}

    mem_ok_16 = peak_rss is not None and peak_rss <= limit_16
    mem_ok_local = peak_rss is not None and peak_rss <= limit_local
    ui_ok = hiccups_500 == 0 and not any(not p["ok"] for p in probes)
    overall_ok = mem_ok_16 and ui_ok and error is None

    summary = {
        "started_at": started_at,
        "duration_s": round(duration_s, 1),
        "requested_minutes": args.minutes,
        "interrupted": interrupted,
        "error": error,
        "machine": {
            "model": sysctl("hw.model"),
            "cpu": platform.processor(),
            "ncpu": os.cpu_count(),
            "mem_mb": round(mem_mb, 0),
            "macos": platform.mac_ver()[0],
            "load_start": [round(x, 2) for x in load_start],
            "load_end": [round(x, 2) for x in load_end],
            "swap_used_mb_start": swap_start,
            "swap_used_mb_end": swap_end,
        },
        "config": {"tier": args.tier, "asr_share": args.asr_share, "cycle_s": args.cycle_s,
                   "probe_s": args.probe_s, "listen_play": args.listen_play},
        "workload": {"feeds": feeds, "listen_ready": listen_ready, "listen_played": listener.played if listener else 0,
                     "translations": sum(1 for e in events if e["event"] == "e2e_stub_translate"),
                     "vmic_writes": len(drv.log_stage_events("latency_speak_vmic_first_write")),
                     "listen_sentences": sum(1 for e in events if e["event"] == "subtitle_final"
                                             and payload(e).get("chain") == "listen")},
        "memory": {
            "peak_total_rss_mb": peak_rss,
            "steady_avg_rss_mb": steady_avg,
            "cpu_pct": stat(cpu),
            "peak_by_process_mb": {k: round(v, 1) for k, v in proc_peak.items()},
            "sys_stats_mem_mb": stat(sys_stats_mem),
            "sys_stats_cpu_pct": stat(sys_stats_cpu),
            "limit_16gb_70pct_mb": round(limit_16, 1),
            "limit_local_70pct_mb": round(limit_local, 1),
            "within_16gb_limit": mem_ok_16,
            "within_local_limit": mem_ok_local,
        },
        "responsiveness_proxy": {
            "probe_ms": probe_stats,
            "over_200ms": hiccups_200,
            "over_500ms": hiccups_500,
            "failures": [p for p in probes if not p["ok"]],
            "pass": ui_ok,
            "note": "H2 动作（perm_state 读服务状态 / window_open 查窗口存在）的回执墙钟延迟，分辨率≈20 ms；"
                    "反映后端/IPC 处理是否被拖慢，不含 WebView 渲染帧时间",
        },
        "degradation": {
            "degraded_tray_states": degraded_states,
            "perf_warnings": perf_warnings,
            "tts_skipped": tts_skips,
            "listen_health_bad": listen_bad,
            "tts_underrun_count": underrun,
        },
        "latency_ms": latency_stats,
        "verdict": {
            "overall_pass_local": overall_ok,
            "memory_16gb_pass": mem_ok_16,
            "responsiveness_pass": ui_ok,
        },
    }

    (out_dir / "summary.json").write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8")

    # ---- 人读报告
    lines = []
    lines.append("# 16GB 联合内存压测报告（本机实测）\n")
    lines.append(f"- 开始：{started_at} · 时长 {duration_s/60:.1f} 分钟（请求 {args.minutes:g} 分钟）")
    if interrupted:
        lines.append("- **被中断**：报告为已采集部分数据。")
    if error:
        lines.append(f"- **错误**：{error}")
    lines.append(f"- 机器：{summary['machine']['model']} · {os.cpu_count()} 核 · "
                 f"物理内存 {mem_mb/1024:.1f} GB · macOS {summary['machine']['macos']}")
    lines.append(f"- 负载：开始 {load_start[0]:.2f} / {load_start[1]:.2f} / {load_start[2]:.2f}，"
                 f"结束 {load_end[0]:.2f} / {load_end[1]:.2f} / {load_end[2]:.2f}（1/5/15 分钟平均）")
    lines.append(f"- 交换区已用：{swap_start} MB → {swap_end} MB")
    lines.append(f"- 配置：tier={args.tier} · asr_share={args.asr_share} · 每 {args.cycle_s}s 一句 · "
                 f"探针 {args.probe_s}s · 旁听播放={'开' if args.listen_play else '关'}")
    lines.append(f"- 工作量：喂入 {feeds} 句；桩翻译 {summary['workload']['translations']} 次；"
                 f"虚拟麦首写 {summary['workload']['vmic_writes']} 次；旁听定稿 {summary['workload']['listen_sentences']} 句；"
                 f"旁听链路就绪={listen_ready}；系统输出播放 {listener.played if listener else 0} 段\n")
    lines.append("## 判据\n")
    lines.append("| 判据 | 门槛 | 本机结果 | 判定 |\n|---|---|---|---|")
    lines.append(f"| 三进程/进程树合计 RSS 峰值 | ≤ 16GB×70% = {limit_16:.0f} MB | {fmt_mb(peak_rss)} | "
                 f"{'通过' if mem_ok_16 else '不通过'} |")
    lines.append(f"| 同上（按本机物理内存 70%） | ≤ {limit_local:.0f} MB | {fmt_mb(peak_rss)} | "
                 f"{'通过' if mem_ok_local else '不通过'} |")
    lines.append(f"| 界面响应代理 >500ms | 0 次 | {hiccups_500} 次 | {'通过' if ui_ok else '不通过'} |")
    lines.append(f"| 界面响应代理 >200ms | 记录 | {hiccups_200} 次 | — |\n")
    lines.append("## 内存\n")
    lines.append(f"- **进程树 RSS 峰值：{fmt_mb(peak_rss)}**（稳态均值 {fmt_mb(steady_avg)}，样本 {len(rss)}）")
    if proc_peak:
        parts = "、".join(f"{k} {v:.0f} MB" for k, v in sorted(proc_peak.items(), key=lambda kv: -kv[1]))
        lines.append(f"- 分进程峰值：{parts}")
    if sys_stats_mem:
        lines.append(f"- 产品 `sys_stats`（仅主进程 RSS）：均值 {stat(sys_stats_mem)['avg']:.0f} MB，"
                     f"峰值 {stat(sys_stats_mem)['max']:.0f} MB")
    lines.append(f"- CPU（进程树合计，多核可 >100）：{json.dumps(stat(cpu), ensure_ascii=False)}\n")
    lines.append("## 界面响应代理（H2 动作回执）\n")
    if probe_stats:
        lines.append(f"- 样本 {probe_stats['count']}：均值 {probe_stats['avg']} ms · p50 {probe_stats['p50']} ms · "
                     f"p95 {probe_stats['p95']} ms · 最大 {probe_stats['max']} ms")
    lines.append(f"- >200 ms：{hiccups_200} 次；>500 ms：{hiccups_500} 次；失败 {len(summary['responsiveness_proxy']['failures'])} 次")
    lines.append("- 口径：H2 动作（读权限状态 / 查窗口存在）的后端处理与 IPC 往返，**不是** WebView 渲染帧时间；"
                 "真机流畅性仍需人工按清单确认。\n")
    lines.append("## 降级与异常事件\n")
    lines.append(f"- `tray_state.degraded=true`：{len(degraded_states)} 次")
    lines.append(f"- `perf_warning`：{len(perf_warnings)} 次")
    lines.append(f"- `tts_skipped`：{len(tts_skips)} 次")
    lines.append(f"- `listen_health` 非 ok：{len(listen_bad)} 次")
    lines.append(f"- `tts_underrun`（app.log）：{underrun} 次")
    if degrade:
        lines.append("\n| t_ms | 事件 | 关键字段 |\n|---|---|---|")
        for d in degrade[:200]:
            fields = {k: v for k, v in d.items() if k not in ("t_ms", "event")}
            lines.append(f"| {d['t_ms']} | {d['event']} | {json.dumps(fields, ensure_ascii=False)} |")
        if len(degrade) > 200:
            lines.append(f"\n（仅列前 200 条，共 {len(degrade)} 条）")
    if latency_stats:
        lines.append("\n## 流水线延迟（app.log `latency_*`）\n")
        lines.append("| 阶段 | 次数 | 均值 ms | p95 ms | 最大 ms |\n|---|---|---|---|---|")
        for k, v in sorted(latency_stats.items()):
            lines.append(f"| {k} | {v['count']} | {v['avg']} | {v['p95']} | {v['max']} |")
    lines.append("\n## 口径与限制\n")
    lines.append("- 识别→翻译→TTS 全开；翻译为 e2e 桩（零网络、零 Key），TTS 为内置 Kokoro（进程内），ASR 也在进程内——"
                 "票面“主进程 + Kokoro + ASR 三进程”是克隆 sidecar 时代的口径，v1 已无独立 Kokoro/ASR 进程。")
    lines.append("- 进程树含 app 主进程及其子进程；ASR/Kokoro 都在主进程内。WebKit/系统拉起的辅助进程无法可靠归属，未计入"
                 "（16GB 真机可用活动监视器把同传箱相关进程合计作为交叉核对）。")
    lines.append("- 音频经 H3 注入麦克风，识别/合成/写虚拟麦都真实执行；未录音回，不判定译音质量。")
    if not listen_ready:
        lines.append("- 旁听链未就绪（系统音频录制授权或播放设备原因），本次数据只覆盖发言链。")
    lines.append("- 本机不是 16GB；16GB 真机必须按发布前人工清单重跑 30 分钟。")
    lines.append(f"- 事件文件 `{run_dir / 'events.ndjson'}` 含识别/翻译文本（产品既有行为），仅留在本机，勿外传。\n")
    (out_dir / "report.md").write_text("\n".join(lines) + "\n", encoding="utf-8")

    print(f"报告：{out_dir / 'report.md'}")
    print(f"摘要：{out_dir / 'summary.json'}")
    print(f"峰值 RSS：{fmt_mb(peak_rss)}（16GB 70% 门槛 {limit_16:.0f} MB）")
    print(f"响应代理：p95 {probe_stats['p95'] if probe_stats else '—'} ms，最大 "
          f"{probe_stats['max'] if probe_stats else '—'} ms，>500ms {hiccups_500} 次")
    if interrupted:
        return 130
    return 0 if overall_ok else 1


if __name__ == "__main__":
    sys.exit(main())
