"""模型计划（最小包 / 推荐包）的唯一真源：`spec/models-manifest.json` 的 `models[]` + `profiles`。

e2e **不维护第二份手写清单**，也**不再读取过渡期的 `delivery` 字段**：预检、L3 用例、R2 基线
都从这里取计划成员与安装目录名。
- `profiles.minimal` 成员：最小包随包、旁听/发言的地基；缺了 L3 硬阻塞。
- `profiles.recommended` 成员：推荐包随包；`recommended` 独有的成员（`asr_stream`、`tts_*`）
  在最小包上按需下载，**不得**成为整层 L3 的阻塞。依赖它的用例在缺模型时 `pytest.skip`
  并写明缺哪一项（SKIP = 未验证，不是 ERROR）。
- 不在任何计划内的可下载候选（如 `tts_fixed` Kokoro）只供特定用例按需使用。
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


PROFILE_RECOMMENDED = "recommended"
PROFILE_MINIMAL = "minimal"
_PROFILE_ORDER = (PROFILE_MINIMAL, PROFILE_RECOMMENDED)


@dataclass(frozen=True)
class Model:
    id: str
    name: str
    kind: str = "directory"  # artifact.kind：file | directory（当前过渡清单按 name 约定推断）
    marker_files: tuple[str, ...] = ()


@dataclass(frozen=True)
class Slot:
    name: str
    model_id: str


@dataclass(frozen=True)
class Profile:
    name: str
    slots: tuple[Slot, ...]  # 保持清单位置顺序

    def ids(self) -> frozenset[str]:
        return frozenset(s.model_id for s in self.slots)

    def slot(self, name: str) -> Slot:
        for s in self.slots:
            if s.name == name:
                return s
        raise KeyError(f"{self.name} 计划没有槽 {name!r}")


@dataclass(frozen=True)
class Catalog:
    """清单的 e2e 只读视图：模型条目 + 两套计划；派生查询都从这里出发。"""

    models: tuple[Model, ...]
    profiles: tuple[Profile, ...]

    def by_id(self, model_id: str) -> Model:
        for m in self.models:
            if m.id == model_id:
                return m
        raise KeyError(f"spec/models-manifest.json 里没有模型 {model_id!r}")

    def profile(self, name: str) -> Profile:
        for p in self.profiles:
            if p.name == name:
                return p
        raise KeyError(f"spec/models-manifest.json 里没有计划 {name!r}")

    def profile_slot(self, profile_name: str, slot: str) -> Model:
        return self.by_id(self.profile(profile_name).slot(slot).model_id)

    def profile_models(self, name: str) -> tuple[Model, ...]:
        ids = self.profile(name).ids()
        return tuple(m for m in self.models if m.id in ids)

    def minimal_models(self) -> tuple[Model, ...]:
        return self.profile_models(PROFILE_MINIMAL)

    def recommended_models(self) -> tuple[Model, ...]:
        return self.profile_models(PROFILE_RECOMMENDED)

    def unplanned_models(self) -> tuple[Model, ...]:
        """可下载候选：不在最小/推荐任一计划内（如 Kokoro `tts_fixed`）。"""
        planned = set().union(*(p.ids() for p in self.profiles))
        return tuple(m for m in self.models if m.id not in planned)

    def in_profile(self, model_id: str, profile_name: str) -> bool:
        return model_id in self.profile(profile_name).ids()


def parse_manifest(data: dict) -> Catalog:
    """把清单 JSON 解析成 e2e 视图；只读计划与安装名，不复制应用侧完整校验。

    清单坏掉（非 v2、缺计划、未知计划、槽指向不存在的模型）时直接报错，让测试红在源头，
    而不是静默按空集合跑绿。安装名优先取 `artifact.name`，过渡清单没有 `artifact` 时回退 `name`。
    """
    version = data.get("schema_version")
    if version != 2:
        raise ValueError(f"e2e 需要 schema_version=2 的 profiles，实际为 {version!r}")
    raw_models = data.get("models")
    if not isinstance(raw_models, list):
        raise ValueError("spec/models-manifest.json 缺少 models 数组")
    models: list[Model] = []
    seen: set[str] = set()
    for entry in raw_models:
        if not isinstance(entry, dict):
            raise ValueError("models[] 的条目必须是对象")
        mid = str(entry.get("id", ""))
        if not mid or mid in _NON_MODEL_IDS:
            continue
        if mid in seen:
            raise ValueError(f"清单模型 id 重复：{mid}")
        seen.add(mid)
        artifact = entry.get("artifact") if isinstance(entry.get("artifact"), dict) else {}
        name = str(artifact.get("name") or entry.get("name", ""))
        kind = str(artifact.get("kind") or ("file" if name.endswith(".onnx") else "directory"))
        models.append(Model(id=mid, name=name, kind=kind,
                            marker_files=tuple(entry.get("marker_files") or ())))
    raw_profiles = data.get("profiles")
    if not isinstance(raw_profiles, dict):
        raise ValueError("spec/models-manifest.json 缺少 profiles")
    unknown = set(raw_profiles) - set(_PROFILE_ORDER)
    if unknown:
        raise ValueError(f"profiles 含未知计划：{sorted(unknown)}")
    profiles: list[Profile] = []
    for plan in _PROFILE_ORDER:
        body = raw_profiles.get(plan)
        slots_raw = body.get("slots") if isinstance(body, dict) else None
        if not isinstance(slots_raw, dict) or not slots_raw:
            raise ValueError(f"profiles.{plan}.slots 缺失或为空")
        slots = tuple(Slot(str(slot), str(mid)) for slot, mid in slots_raw.items())
        for slot in slots:
            if slot.model_id not in seen:
                raise ValueError(f"profiles.{plan}.{slot.name} 指向不存在的模型 {slot.model_id}")
        profiles.append(Profile(name=plan, slots=slots))
    return Catalog(models=tuple(models), profiles=tuple(profiles))


@lru_cache(maxsize=1)
def catalog() -> Catalog:
    return parse_manifest(json.loads(Path(MANIFEST).read_text(encoding="utf-8")))


def all_models() -> tuple[Model, ...]:
    """清单里的模型条目（顺序按清单；`driver` 除外）。"""
    return catalog().models


def by_id(model_id: str) -> Model:
    return catalog().by_id(model_id)


def minimal_models() -> tuple[Model, ...]:
    return catalog().minimal_models()


def in_profile(model_id: str, profile_name: str) -> bool:
    return catalog().in_profile(model_id, profile_name)


def models_root() -> Path:
    """模型根目录（`PTT_MODELS_DIR` 优先；缺省与 app 相同：`.cache/models`）。"""
    env = os.environ.get("PTT_MODELS_DIR")
    return Path(env) if env else paths.MODELS


def install_path(m: Model, root: Path | None = None) -> Path:
    """安装位置：清单 `artifact.name`（过渡清单回退 `name`）就是目录名/文件名。"""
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
