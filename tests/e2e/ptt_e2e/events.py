"""H1 事件落盘（NDJSON）的读取与等待。契约见 spec/ipc/18-e2e-hooks.md。

每行 `{"t_ms":<app 内单调毫秒>,"event":名,"data":载荷}`。`data` 是 IPC 事件整个信封（含 `data.data` 业务载荷）。
文本（识别原文/译文）只会出现在这个文件里；报告默认不回显全文，只回显相似度（见 report.py）。
"""

from __future__ import annotations

import json
import time
from pathlib import Path
from typing import Callable


class EventLog:
    def __init__(self, path: Path):
        self.path = path
        self._events: list[dict] = []
        self._pos = 0

    def poll(self) -> list[dict]:
        """读新增的完整行（半行留到下次）。

        被测 app 每次启动都会**重建** H1 落盘文件（截断）；同一 `AppDriver` 重启会看到比原偏移更小的文件，
        此时必须回到文件头，否则永远读不到新进程的事件（缓存里只剩上一轮的旧事件）。
        """
        try:
            size = self.path.stat().st_size
        except FileNotFoundError:
            return []
        if size < self._pos:
            # 新进程截断重写了文件：偏移回到文件头，**旧进程的事件缓存也必须清掉**，
            # 否则 `find/wait_for` 会命中上一轮（E-11）。
            self._pos = 0
            self._events.clear()
        try:
            with open(self.path, "rb") as f:
                f.seek(self._pos)
                chunk = f.read()
        except FileNotFoundError:
            return []
        end = chunk.rfind(b"\n")
        if end < 0:
            return []
        self._pos += end + 1
        new = []
        for line in chunk[: end + 1].splitlines():
            try:
                new.append(json.loads(line))
            except json.JSONDecodeError:
                continue
        self._events += new
        return new

    @property
    def events(self) -> list[dict]:
        self.poll()
        return list(self._events)

    def reset(self) -> None:
        """丢弃缓存并从文件头重读（同一 driver 重启前调用，避免上一轮事件混进本轮）。"""
        self._events.clear()
        self._pos = 0

    def find(self, name: str, pred: Callable[[dict], bool] | None = None, after_t_ms: float = -1) -> dict | None:
        for e in self.events:
            if e["event"] == name and e["t_ms"] >= after_t_ms and (pred is None or pred(e)):
                return e
        return None

    def wait_for(self, name: str, pred: Callable[[dict], bool] | None = None, *, timeout: float = 30.0,
                 after_t_ms: float = -1, poll_s: float = 0.02) -> dict:
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            e = self.find(name, pred, after_t_ms)
            if e is not None:
                return e
            time.sleep(poll_s)
        raise TimeoutError(f"{timeout:.0f}s 内未等到事件 {name}（已收到 {len(self._events)} 条：{sorted({e['event'] for e in self._events})}）")

    def count(self, name: str) -> int:
        return sum(1 for e in self.events if e["event"] == name)


def payload(e: dict) -> dict:
    """取业务载荷：IPC 信封里的 `data`；e2e_* 自有事件本身的 `data`。"""
    d = e.get("data", {})
    return d.get("data", d) if isinstance(d, dict) else {}


BACKLOG_FIELDS = ("q_s", "q_t", "lag_sub_s", "lag_tts_s")


def backlog_axes(events: list[dict]) -> dict[str, float]:
    """`backlog_level` 事件里的四条量取整轮最大值（缺字段按 0；没有事件时全 0）。

    N-1157（T3）：`lag_tts_s`（朗读轴，用户耳朵）与 `lag_sub_s`（字幕轴，用户眼睛）必须能分开取，
    不能再用“有没有非 L0 档位”混为一谈。`backlog_level` 只在档位变化时发，载荷带当时全字段
    （含 L0 恢复那条），所以最大值就是本轮最差时刻；没有事件 = 从未升档 = 0。
    """
    out = {k: 0.0 for k in BACKLOG_FIELDS}
    for e in events:
        if e.get("event") != "backlog_level":
            continue
        p = payload(e)
        for k in BACKLOG_FIELDS:
            v = p.get(k)
            if isinstance(v, (int, float)):
                out[k] = max(out[k], float(v))
    return out
