"""e2e L4 骨架：只验证报告层级与预检接线，不联网、不出声。

真实用例（C1/C2/C3）见同目录；它们必须复用 L3 的
AppDriver/Recorder/度量，而不是另起一套驱动。
"""

from __future__ import annotations

import time

import pytest

from ptt_e2e import env_check, report


@pytest.mark.l4
@pytest.mark.scenario("L4-skeleton")
def test_l4_skeleton_report_level_and_preflight(case, run_dir, l4_checks):
    """L4 骨架：报告 level=l4 + 预检项齐备（不联网/不出声）"""
    assert case.level == "l4", "conftest 必须把 tests/e2e/l4 记为 l4（否则报告会混进 l1）"
    assert run_dir.is_dir(), "L4 必须复用 e2e 产物目录（report-l4.json 写在同一个 run dir）"
    ids = {c.id for c in l4_checks}
    assert {"l4.adc", "l4.gemini", "l4.magpie", "l4.dev.blackhole2", "l4.dev.output"} <= ids
    assert all(c.status in (env_check.OK, env_check.MISSING, env_check.WARN) for c in l4_checks)
    rep = report.build([case.finalize()], level="l4", started_at=time.time())
    assert rep["level"] == "l4"
    assert rep["cases"] and rep["cases"][0]["level"] == "l4"
