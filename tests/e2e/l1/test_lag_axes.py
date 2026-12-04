"""L1：积压阶梯的两条滞后轴（N-1157，T3）。

`lag_tts_s`（朗读轴，用户耳朵）与 `lag_sub_s`（字幕轴，用户眼睛）必须分开读、分开判：
旧断言把任何非 L0 档位都叫“朗读队列堆积”，把 CPU 争用下的字幕滞后（`lag_sub=8.34s` 而
`q_s=0 / lag_tts=0`）误报成朗读问题。契约见 `spec/state-machine/03-backlog-ux.md`，
阈值与依据见 `tests/e2e/thresholds.toml` 的 `[m2b.lag_tts_s]` / `[m2b.lag_sub_s]`。
"""

from __future__ import annotations

import tomllib

from ptt_e2e.events import backlog_axes
from ptt_e2e.paths import THRESHOLDS


def test_m2b_lag_axes_are_two_independent_thresholds():
    """两条轴各有独立阈值、各有依据，且朗读轴门槛严于字幕轴。"""
    data = tomllib.loads(THRESHOLDS.read_text())["m2b"]
    assert "lag_tts_s" in data and "lag_sub_s" in data
    assert data["lag_tts_s"]["basis"].strip() and data["lag_sub_s"]["basis"].strip()
    assert float(data["lag_tts_s"]["value"]) < float(data["lag_sub_s"]["value"]), \
        "朗读轴（耳朵）应比字幕轴（眼睛）更严：字幕可以在产品自愈边界内落后更久"


def test_backlog_axes_split_reading_from_subtitles():
    """N-1157 的现场样本（lag_sub=8.34s、q_s=0/lag_tts=0）必须被读成“字幕轴超、朗读轴正常”。"""
    events = [
        {"t_ms": 1, "event": "backlog_level", "data": {"level": "L3", "prev": "L0", "reason": "lag_sub",
                                                       "q_t": 0, "q_s": 0, "lag_sub_s": 8.34, "lag_tts_s": 0.0}},
        {"t_ms": 2, "event": "backlog_level", "data": {"level": "L0", "prev": "L3", "reason": "recovered",
                                                       "q_t": 0, "q_s": 0, "lag_sub_s": 1.0, "lag_tts_s": 0.0}},
    ]
    axes = backlog_axes(events)
    assert axes["lag_sub_s"] == 8.34 and axes["lag_tts_s"] == 0.0
    assert axes["q_s"] == 0 and axes["q_t"] == 0
    # 没有 backlog_level 事件 = 从未升档，两条轴都是 0（不能因为“没有事件”而误判为缺数据）。
    assert backlog_axes([]) == {"q_s": 0.0, "q_t": 0.0, "lag_sub_s": 0.0, "lag_tts_s": 0.0}
