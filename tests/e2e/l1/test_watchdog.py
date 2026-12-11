"""N-1138：L3 单用例看门狗与设备集合检查的自身单测（纯 Python，无设备）。

看门狗的价值是“挂起时必须红，且红得能看懂”；这里用故意 sleep 的 dummy 用例 + 很小超时证明它会红、
信息包含秒数/用例名/排查提示/留证目录；再用正常短用例证明它不会误杀。
"""

from __future__ import annotations

import signal
import subprocess
import sys
import time

import pytest

from ptt_e2e import watchdog
from ptt_e2e.app_driver import _LIVE_APP_PROCS, terminate_live_apps
from ptt_e2e.audio_io import device_set_diff


def test_case_timeout_seconds_prefers_marker_then_env_then_default(monkeypatch):
    monkeypatch.delenv(watchdog.TIMEOUT_ENV, raising=False)
    assert watchdog.case_timeout_seconds() == watchdog.DEFAULT_CASE_TIMEOUT_S
    monkeypatch.setenv(watchdog.TIMEOUT_ENV, "42")
    assert watchdog.case_timeout_seconds() == 42.0
    # 用例标记优先于环境变量；非法/非正数回退到下一级。
    assert watchdog.case_timeout_seconds((7,)) == 7.0
    assert watchdog.case_timeout_seconds(("bad",)) == 42.0
    assert watchdog.case_timeout_seconds((0,)) == 42.0
    monkeypatch.setenv(watchdog.TIMEOUT_ENV, "not-a-number")
    assert watchdog.case_timeout_seconds() == watchdog.DEFAULT_CASE_TIMEOUT_S


def test_watchdog_fails_a_sleeping_dummy_case_with_clear_message(tmp_path):
    t0 = time.monotonic()
    with pytest.raises(watchdog.CaseTimeout) as ei:
        with watchdog.case_timeout(0.2, name="dummy_sleeping_case", evidence_dir=tmp_path):
            time.sleep(5)
    elapsed = time.monotonic() - t0
    msg = str(ei.value)
    assert elapsed < 3.0, f"看门狗没有按 0.2s 打断（实际 {elapsed:.2f}s）"
    for fragment in ("0.2s", "dummy_sleeping_case", "环境/挂起", "音频设备", str(tmp_path)):
        assert fragment in msg, f"超时信息缺少 {fragment!r}：{msg}"


def test_watchdog_leaves_a_normal_case_alone():
    with watchdog.case_timeout(2.0, name="fast_case"):
        time.sleep(0.05)


def test_watchdog_runs_cleanup_before_raising_and_restores_alarm():
    previous = signal.getsignal(signal.SIGALRM)
    calls: list[int] = []
    with pytest.raises(watchdog.CaseTimeout) as ei:
        with watchdog.case_timeout(0.1, name="dummy", on_timeout=lambda: calls.append(1) or [123]):
            time.sleep(5)
    assert calls == [1], "超时前没有调用清理回调（被测 app 进程会残留）"
    assert "123" in str(ei.value), "清理结果（被终止的 pid）应写进超时信息"
    assert signal.getsignal(signal.SIGALRM) == previous, "SIGALRM handler 没有恢复"
    assert signal.getitimer(signal.ITIMER_REAL) == (0.0, 0.0), "定时器没有取消，可能污染后续用例"


def test_terminate_live_apps_kills_registered_processes():
    """超时兜底：注册过的被测 app 必须被终止，且从登记表移除（不污染后续用例）。"""
    proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
    _LIVE_APP_PROCS.add(proc)
    try:
        killed = terminate_live_apps(grace_s=3.0)
        assert proc.pid in killed
        assert proc.poll() is not None, "注册的 app 进程没有被终止"
        assert proc not in _LIVE_APP_PROCS
    finally:
        if proc.poll() is None:  # 测试自身失败时别留孤儿
            proc.kill()
            proc.wait(timeout=5)
        _LIVE_APP_PROCS.discard(proc)


def test_device_set_diff_reports_added_and_removed():
    base = [("BlackHole 2ch", "input"), ("BlackHole 2ch", "output"), ("MacBook Speakers", "output")]
    cur = [("BlackHole 2ch", "input"), ("BlackHole 2ch", "output"), ("AirPods", "output")]
    added, removed = device_set_diff(base, cur)
    assert added == [("AirPods", "output")]
    assert removed == [("MacBook Speakers", "output")]
    assert device_set_diff(base, base) == ([], [])
