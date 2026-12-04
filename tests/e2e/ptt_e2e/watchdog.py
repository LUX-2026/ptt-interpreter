"""L3 单用例看门狗（N-1138）：在 pytest 主线程用 `signal.setitimer` 给每个 L3 用例设墙钟上限。

背景：2026-11-19 用户中途插拔耳机、默认输出切换，旁听 CoreOS tap 重建期间 app 启动/收尾与虚拟麦写入
原地挂起（M5-b 1054.6s、M4-a 2844.2s、M3-mic 203.4s），用例侧没有任何单步护栏。
超时不是断言失败，而是**环境/挂起错误**：消息里写明秒数、用例名、可能原因与留证目录，
并尽力终止该用例启动的被测 app 进程（`app_driver.terminate_live_apps`），避免污染后续用例。

不引入新依赖（C16）：只用标准库；`pytest-timeout` 即使环境里有也不用，保持可移植。
看门狗只装给 `l3` 标记用例；L1/L2 纯 Python/无设备，不设超时。
"""

from __future__ import annotations

import os
import signal
import threading
from contextlib import contextmanager

# 单用例默认上限：正常 L3 用例 5–60s（最长的 R2 约 52s），180s 只拦“挂起”，不参与判定。
DEFAULT_CASE_TIMEOUT_S = 180.0
TIMEOUT_ENV = "PTT_E2E_CASE_TIMEOUT_S"

# 超时提示里固定的排查方向：与 N-1138 的现场一致。
HANG_HINT = (
    "可能原因：音频设备被插拔或默认输出被切换、设备被其它应用占用；"
    "app 启动/收尾或虚拟麦写入可能已挂起"
)


class CaseTimeout(RuntimeError):
    """单用例超时：环境/挂起，不是断言失败（非 AssertionError → 报告里记 ERROR）。"""


def case_timeout_seconds(marker_args: tuple | list | None = None, *, env: dict | None = None) -> float:
    """确定单个 L3 用例的超时秒数：用例标记 > `PTT_E2E_CASE_TIMEOUT_S` > 默认 180s。

    `marker_args` 是 `@pytest.mark.case_timeout(秒)` 的参数；非法/非正数按下一级回退，
    绝不让看门狗变成“0 秒立刻超时”或“永远不超时”。
    """
    if marker_args:
        try:
            secs = float(marker_args[0])
            if secs > 0:
                return secs
        except (TypeError, ValueError):
            pass
    source = os.environ if env is None else env
    raw = source.get(TIMEOUT_ENV)
    if raw:
        try:
            secs = float(raw)
            if secs > 0:
                return secs
        except (TypeError, ValueError):
            pass
    return DEFAULT_CASE_TIMEOUT_S


@contextmanager
def case_timeout(seconds: float, *, name: str, evidence_dir=None, on_timeout=None):  # noqa: ANN001
    """给 with 内的同步代码设墙钟上限；超时抛 `CaseTimeout`（带排查信息）。

    - 只在主线程生效：`signal.setitimer` 只能装在主线程；pytest 的用例本来就在主线程。
    - `on_timeout` 在抛异常**之前**调用（用于终止被测 app 进程），返回值会写进错误消息；
      回调自身出错不影响抛超时异常。
    - 正常结束/异常结束都会取消定时器并恢复原来的 SIGALRM handler，不干扰后续用例。
    """
    if seconds is None or seconds <= 0 or threading.current_thread() is not threading.main_thread():
        yield
        return

    secs = float(seconds)
    previous = signal.getsignal(signal.SIGALRM)

    def _on_alarm(_signum, _frame):  # noqa: ANN001
        killed: list = []
        if on_timeout is not None:
            try:
                killed = list(on_timeout() or [])
            except Exception:  # noqa: BLE001 - 清理失败也要照常报超时
                killed = []
        msg = (
            f"用例超时（{secs:g}s）：{name} 在限时内未结束，判为环境/挂起（不是断言失败）。"
            f"{HANG_HINT}。已尽力终止被测 app 进程：{killed or '无'}；"
            f"留证目录：{evidence_dir if evidence_dir is not None else '（未指定）'}"
        )
        raise CaseTimeout(msg)

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.setitimer(signal.ITIMER_REAL, secs)
    try:
        yield
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)
