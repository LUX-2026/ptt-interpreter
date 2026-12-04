"""路径约定：仓库根、缓存目录、e2e 产物目录。全部相对本文件推导，不依赖当前工作目录。"""

from __future__ import annotations

import os
import subprocess
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
E2E_DIR = REPO / "tests" / "e2e"
GOLDEN = REPO / "tests" / "audio-golden"
SYNTHETIC = REPO / "tests" / "fixtures" / "synthetic"
CACHE = REPO / ".cache"
VENV = CACHE / "e2e-venv"
TARGET = CACHE / "e2e-target"
RUNS = CACHE / "e2e"
APP_NAME = "同传箱E2E"
BUNDLE_ID = "com.local.tongchuanxiang.e2e"
# 被测 app（e2e-setup.sh 构建并签名后放这里；绝不动 /Applications）。
APP_DIR = CACHE / "e2e-app"
APP_BUNDLE = APP_DIR / f"{APP_NAME}.app"
MODELS = Path(os.environ.get("PTT_MODELS_DIR", CACHE / "models"))
THRESHOLDS = E2E_DIR / "thresholds.toml"


def git_sha() -> str:
    try:
        r = subprocess.run(["git", "-C", str(REPO), "rev-parse", "HEAD"], capture_output=True, text=True, check=True)
        return r.stdout.strip()
    except Exception:  # noqa: BLE001 - 报告里写 unknown 即可
        return "unknown"


def new_run_dir(stamp: str | None = None) -> Path:
    """`.cache/e2e/<时间戳>/`（绝不删除已有内容）。PTT_E2E_RUN_DIR 由 scripts/e2e.sh 指定，让 shell 与 Python 共用一个目录。"""
    env = os.environ.get("PTT_E2E_RUN_DIR")
    d = Path(env) if env else RUNS / (stamp or time.strftime("%Y%m%d-%H%M%S"))
    d.mkdir(parents=True, exist_ok=True)
    return d
