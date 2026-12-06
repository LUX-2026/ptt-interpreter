#!/usr/bin/env python3
"""拒绝码双向对账：spec/ipc 的 rejected:<id> ↔ Rust 代码里的同名字面量。

- spec → 代码：spec 登记了、代码没有同名 → 规格写了不存在的拒绝（例：spec 写
  vmic_probe_failed，代码写 virtual_mic_probe_failed）。
- 代码 → spec：代码会返回、spec 没登记 → 前端与文档无法依赖（例：glossary_* 系列）。
spec 的 `rejected:a|b|c` 链式写法按每个成员展开；代码两种写法都认：
`AppErrorDto::rejected("x")` / `AppError::with_detail(_, "rejected:x")` 形态的 detail 字面量。

用法：python3 scripts/check-rejected-codes.py   （只读、幂等）
退出码：0 通过；1 有不一致。
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SPEC_DIR = ROOT / "spec" / "ipc"
CODE_DIRS = [ROOT / "apps" / "desktop" / "src-tauri" / "src", ROOT / "crates"]

CHAIN = re.compile(r"rejected:([a-z_]+(?:\|[a-z_]+)*)")
CALL = re.compile(r'rejected\(\s*"([a-z_]+)"|"rejected:([a-z_]+)"')


def spec_ids() -> set[str]:
    text = "\n".join(p.read_text(encoding="utf-8") for p in sorted(SPEC_DIR.glob("*.md")))
    ids: set[str] = set()
    for m in CHAIN.finditer(text):
        ids.update(m.group(1).split("|"))
    return ids


def code_ids() -> dict[str, set[str]]:
    found: dict[str, set[str]] = {}
    for base in CODE_DIRS:
        for f in base.rglob("*.rs"):
            src = f.read_text(encoding="utf-8", errors="ignore")
            for m in CALL.finditer(src):
                key = m.group(1) or m.group(2)
                found.setdefault(key, set()).add(str(f.relative_to(ROOT)))
    return found


def main() -> int:
    spec, code = spec_ids(), code_ids()
    if not spec:
        print(f"✗ 没在 {SPEC_DIR.relative_to(ROOT)} 找到 rejected:<id>")
        return 1

    missing_in_code = sorted(spec - set(code))
    missing_in_spec = sorted(set(code) - spec)
    if not missing_in_code and not missing_in_spec:
        print(f"拒绝码对账通过：spec {len(spec)} 条、代码 {len(code)} 条，双向一致")
        return 0

    for name in missing_in_code:
        print(f"✗ rejected:{name} 在 spec 登记了，代码里没有同名字面量")
    for name in missing_in_spec:
        where = sorted(code[name])[:2]
        print(f"✗ rejected:{name} 在代码里返回，spec/ipc 没有登记（{', '.join(where)}）")
    print("拒绝码对账：未通过")
    return 1


if __name__ == "__main__":
    sys.exit(main())
