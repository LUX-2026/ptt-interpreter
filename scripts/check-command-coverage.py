#!/usr/bin/env python3
"""命令注册表 ↔ e2e 遍历表静态对账。

`apps/desktop/src-tauri/tests/e2e_wiring_models.rs` 里有一条运行时用例会遍历注册表并
panic 于漏登记；它只在 macOS 的 Rust 测试作业里跑。本脚本在 `static` 作业（ubuntu，秒级）
就把同一类差异拦下来：新增命令却没有在遍历表里 `call!`/`via_state!`/`skip!` 登记。

注册表的解析口径与那条用例保持一致：`ipc.rs` 的 `collect_commands![ ... ]`，按逗号切分，
取 `::` 最后一段。
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
IPC = ROOT / "apps/desktop/src-tauri/src/ipc.rs"
COVERAGE = ROOT / "apps/desktop/src-tauri/tests/e2e_wiring_models.rs"

REGISTRY_OPEN = "collect_commands!["
COVERAGE_RE = re.compile(
    r'\b(?:call|via_state|skip)!\s*\(\s*"([a-z0-9_]+)"'  # 遍历表宏
    r'|covered\.push\(\s*"([a-z0-9_]+)"\s*\)'  # 少量命令不经宏，直接调用后登记
)


def coverage_names(src: str) -> list[str]:
    return [a or b for a, b in COVERAGE_RE.findall(src)]


def fail(msg: str) -> None:
    print(f"命令覆盖检查失败：{msg}", file=sys.stderr)
    sys.exit(1)


def registered(src: str) -> list[str]:
    start = src.find(REGISTRY_OPEN)
    if start < 0:
        fail(f"{IPC} 找不到 {REGISTRY_OPEN}")
    start += len(REGISTRY_OPEN)
    end = src.find("])", start)
    if end < 0:
        fail(f"{IPC} 的 {REGISTRY_OPEN} 未闭合")
    names = []
    for item in src[start:end].split(","):
        name = item.strip().rsplit("::", 1)[-1]
        if name:
            names.append(name)
    return names


def selftest() -> None:
    reg = registered("x .commands(collect_commands![a::b, c, s::d])")
    assert reg == ["b", "c", "d"], reg
    cov = coverage_names(
        'call!("b", f()); skip!("c", "原因"); covered.push("d");'
    )
    assert cov == ["b", "c", "d"], cov
    print("命令覆盖检查自检通过")


def main() -> None:
    if sys.argv[1:] == ["--selftest"]:
        selftest()
        return
    if sys.argv[1:]:
        fail(f"未知参数：{sys.argv[1:]}")
    try:
        reg = registered(IPC.read_text(encoding="utf-8"))
        covered = coverage_names(COVERAGE.read_text(encoding="utf-8"))
    except OSError as e:
        fail(str(e))
    if not reg:
        fail("注册表为空（解析口径可能已变）")
    if not covered:
        fail("遍历表为空（解析口径可能已变）")
    reg_set, cov_set = set(reg), set(covered)
    missing = sorted(reg_set - cov_set)
    extra = sorted(cov_set - reg_set)
    if missing or extra:
        if missing:
            print(f"未在 e2e 遍历表登记：{missing}", file=sys.stderr)
        if extra:
            print(f"遍历表里有、注册表里没有：{extra}", file=sys.stderr)
        print(
            "在 apps/desktop/src-tauri/tests/e2e_wiring_models.rs 的遍历表里补登记"
            "（call!/via_state!/skip!，skip 必须写原因）。",
            file=sys.stderr,
        )
        sys.exit(1)
    print(f"命令覆盖检查通过：注册表 {len(reg_set)} 条，遍历表 {len(cov_set)} 条")


if __name__ == "__main__":
    main()
