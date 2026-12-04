"""e2e L4 的 pytest 接线：默认关闭，直接 pytest 也必须显式 PTT_E2E_CLOUD=1。

入口 `scripts/e2e.sh` 会先做同样的 opt-in 检查；这里再兜一层，防止绕过脚本直接跑联网/计费用例。
骨架与预检只用只读、不联网的 `l4_checks`；真实用例（C1/C2/C3）由此目录的测试文件自行加
`@pytest.mark.l4` + `@pytest.mark.scenario(...)`，并复用根 conftest 的 `case` / `run_dir` fixture。
"""

from __future__ import annotations

import os

import pytest

from ptt_e2e import env_check


@pytest.fixture(autouse=True)
def _l4_requires_optin() -> None:
    if os.environ.get("PTT_E2E_CLOUD") != "1":
        pytest.skip("e2e L4 需 PTT_E2E_CLOUD=1（入口 scripts/e2e.sh 会拒绝；本用例不执行）")


@pytest.fixture(scope="session")
def l4_checks() -> list[env_check.Check]:
    """L4 预检（只读、不联网）：ADC、Gemini 项目/区域、magpie 默认值、BlackHole 2ch/输出设备。"""
    return env_check.check_l4(probe=False)
