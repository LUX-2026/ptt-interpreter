"""模型「必需 / 可选」分类的唯一真源：`spec/models-manifest.json` 的 `models[].delivery`（T1）。

e2e **不维护第二份手写清单**：预检、L3 用例、R2 基线都从这里取分类与安装目录名。
- `delivery == "required"`：产品首启必须备齐；缺了 app 的旁听/发言链路本身就不完整 → L3 硬阻塞。
- `delivery == "optional"`：按需下载；**不得**成为整层 L3 的阻塞。依赖它的用例在缺模型时
  `pytest.skip` 并写明缺哪一项（SKIP = 未验证，不是 ERROR）。
- `driver`（BlackHole 安装包）不是模型文件，由 `env_check.check_virtual_devices` 直接查设备/驱动。
"""

from __future__ import annotations

import json
import os
from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path

from . import paths

MANIFEST = paths.REPO / "spec" / "models-manifest.json"
# 测试侧不当作“模型目录”检查的条目（驱动由设备/驱动文件检查覆盖）。
_NON_MODEL_IDS = frozenset({"driver"})


@dataclass(frozen=True)
class Model:
    id: str
    delivery: str  # required | optional
    name: str
    marker_files: tuple[str, ...] = ()

    @property
    def required(self) -> bool:
        return self.delivery == "required"


@lru_cache(maxsize=1)
def all_models() -> tuple[Model, ...]:
    """清单里的模型条目（顺序按清单；`driver` 除外）。分类只读 `delivery`，缺省按 optional。"""
    data = json.loads(Path(MANIFEST).read_text())
    out: list[Model] = []
    for m in data.get("models", []):
        mid = str(m.get("id", ""))
        if not mid or mid in _NON_MODEL_IDS:
            continue
        out.append(Model(id=mid, delivery=str(m.get("delivery", "optional")), name=str(m.get("name", "")),
                         marker_files=tuple(m.get("marker_files") or ())))
    return tuple(out)


def by_id(model_id: str) -> Model:
    for m in all_models():
        if m.id == model_id:
            return m
    raise KeyError(f"spec/models-manifest.json 里没有模型 {model_id!r}")


def required() -> tuple[Model, ...]:
    return tuple(m for m in all_models() if m.required)


def optional() -> tuple[Model, ...]:
    return tuple(m for m in all_models() if not m.required)


def models_root() -> Path:
    """模型根目录（`PTT_MODELS_DIR` 优先；缺省与 app 相同：`.cache/models`）。"""
    env = os.environ.get("PTT_MODELS_DIR")
    return Path(env) if env else paths.MODELS


def install_path(m: Model, root: Path | None = None) -> Path:
    """安装位置：清单 `name` 就是目录名/文件名（`vad` 等文件型是单个文件名）。"""
    return (root or models_root()) / m.name


def is_installed(m: Model, root: Path | None = None) -> bool:
    """已安装判定：文件型看文件；目录型有 `marker_files` 就逐个复核，否则要求目录非空。"""
    p = install_path(m, root)
    if not p.exists():
        return False
    if p.is_file():
        return True
    if m.marker_files:
        return all((p / rel).exists() for rel in m.marker_files)
    return p.is_dir() and any(p.iterdir())
