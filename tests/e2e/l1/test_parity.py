"""L1：Python 度量库与 Rust `loopback_analysis.rs` 口径对拍。

同一份确定性信号配方（fixtures/parity.json 的 `recipe`）两边各自生成并分析，结果必须与 `expected` 一致；
Rust 侧见 apps/desktop/src-tauri/tests/e2e_metrics_parity.rs。

**真值来源（E-17）**：`expected` 是解析推导（纯正弦的 RMS = A²/2 × 有声占比；窗口、有声区间、缺口都按定义算），
由本文件的 `analytic_truth()` 独立算出，**不由被测的 `metrics` 模块生成**。改了任一边的口径：
先用人工 diff 确认公式/夹具改动，再改 `parity.json`（重生成需人看，不再有自动重生成开关）。
"""

from __future__ import annotations

import json
import math
from pathlib import Path

import numpy as np
import pytest

from ptt_e2e import metrics as m

FIX = Path(__file__).resolve().parents[1] / "fixtures" / "parity.json"
RECIPE = {
    "rate": 16000,
    "hz": 440.0,
    # (时长 ms, 振幅)；振幅 0 = 数字静音。构造：开头静音、一段长语音、400ms 缺口、短语音、150ms 边界抖动、尾语音、尾静音。
    "segments": [[300, 0.0], [1500, 0.3], [400, 0.0], [800, 0.2], [150, 0.0], [600, 0.25], [500, 0.0]],
}


def build_signal(recipe: dict) -> np.ndarray:
    parts, idx = [], 0
    for dur_ms, amp in recipe["segments"]:
        n = recipe["rate"] * dur_ms // 1000
        t = (np.arange(idx, idx + n)) / recipe["rate"]
        parts.append((amp * np.sin(2 * np.pi * recipe["hz"] * t)).astype(np.float32))
        idx += n
    return np.concatenate(parts)


def analytic_truth(recipe: dict) -> dict:
    """与 `metrics.py` 完全独立的解析真值：不 import 被测实现，纯公式推导。"""
    rate = recipe["rate"]
    segs, idx = [], 0
    for dur_ms, amp in recipe["segments"]:
        n = rate * dur_ms // 1000
        segs.append((idx, idx + n, float(amp)))
        idx += n
    total = idx
    duration_ms = total * 1000 // rate
    win = rate * m.WINDOW_MS // 1000
    nwin = -(-total // win)  # ceil
    windows: list[float] = []
    for i in range(nwin):
        a, b = i * win, min((i + 1) * win, total)
        power = 0.0
        for s, e, amp in segs:
            overlap = max(0, min(b, e) - max(a, s))
            if overlap and amp:
                # 纯正弦在一个窗口内的均方 = A²/2 × 有声采样占比
                power += (amp * amp / 2.0) * (overlap / (b - a))
        windows.append(m.SILENT_DBFS if power <= 1e-12 else round(10.0 * math.log10(power), 1))
    active = [i for i, v in enumerate(windows) if v > m.ACTIVE_FLOOR_DBFS]
    first, last = active[0] * m.WINDOW_MS, (active[-1] + 1) * m.WINDOW_MS
    gaps: list[list[int]] = []
    run: int | None = None
    hi = -(-duration_ms // m.WINDOW_MS)
    for i in range(hi):
        quiet = i >= len(windows) or windows[i] <= m.ACTIVE_FLOOR_DBFS
        if quiet and run is None:
            run = i
        elif not quiet and run is not None:
            if (i - run) * m.WINDOW_MS > m.MAX_GAP_MS:
                gaps.append([run * m.WINDOW_MS, i * m.WINDOW_MS])
            run = None
    if run is not None and (hi - run) * m.WINDOW_MS > m.MAX_GAP_MS:
        gaps.append([run * m.WINDOW_MS, hi * m.WINDOW_MS])
    return {
        "duration_ms": duration_ms,
        "windows_dbfs": windows,
        "first_active_ms": first,
        "last_active_ms": last,
        "active_ratio": round(len(active) / nwin, 4),
        "gaps": gaps,
    }


def compute(recipe: dict) -> dict:
    a = m.analyze(build_signal(recipe), recipe["rate"])
    return {
        "duration_ms": a.duration_ms,
        "windows_dbfs": [round(w, 1) for w in a.windows_dbfs],
        "first_active_ms": a.first_active_ms,
        "last_active_ms": a.last_active_ms,
        "active_ratio": round(a.active_ratio, 4),
        "gaps": [list(g) for g in m.gaps(a, [(0, a.duration_ms)])],
    }


def assert_matches(got: dict, exp: dict, *, window_tol: float = 0.1) -> None:
    assert got["duration_ms"] == exp["duration_ms"]
    assert got["first_active_ms"] == exp["first_active_ms"] and got["last_active_ms"] == exp["last_active_ms"]
    assert got["gaps"] == exp["gaps"]
    assert got["active_ratio"] == pytest.approx(exp["active_ratio"], abs=1e-4)
    assert len(got["windows_dbfs"]) == len(exp["windows_dbfs"])
    assert max(abs(a - b) for a, b in zip(got["windows_dbfs"], exp["windows_dbfs"])) <= window_tol


def test_python_metrics_match_analytic_truth():
    assert_matches(compute(RECIPE), analytic_truth(RECIPE))


def test_fixture_expected_matches_analytic_truth():
    """夹具里的 expected 必须等于解析真值；它由人写入，不允许被测实现自动重生成。"""
    data = json.loads(FIX.read_text())
    assert data["recipe"] == RECIPE, "配方被改动：请人工确认后同时更新 recipe 与 expected"
    assert_matches(data["expected"], analytic_truth(RECIPE), window_tol=0.1)


def test_regen_env_no_longer_rewrites_the_fixture(monkeypatch):
    """E-17：旧的自动重生成开关不再生效；置位时夹具必须原样不动。"""
    before = FIX.read_text()
    monkeypatch.setenv("PTT_E2E_REGEN_PARITY", "1")
    assert_matches(compute(RECIPE), analytic_truth(RECIPE))
    assert FIX.read_text() == before
