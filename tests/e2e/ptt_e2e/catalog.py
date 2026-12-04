"""场景目录（`scripts/e2e.sh --list`）：用标准库 ast 扫描 l3/、l4/ 下带 `@pytest.mark.scenario("ID")` 的用例 + 静态的 L1/L2 清单。

纯标准库（无 venv 也能 --list）。加新场景只需在用例上打 `scenario` 标记并写好 docstring 第一行，本目录自动出现。
`--level l4` 只列 e2e L4（真实外联层）；裸 `--list` 列出全部层级（含 L4），但不会执行任何用例。
"""

from __future__ import annotations

import ast
import sys
from pathlib import Path

E2E = Path(__file__).resolve().parents[1]

# L2：现有 Rust 装配测试（scenario → cargo 测试二进制）。新增 L2 用例把二进制名加进来。
L2 = {
    "M3-a": ("e2e_wiring_m3a", "M3-a 确认窗文本 + 发送后整句译音写入虚拟麦（全 fake）"),
    "R2": ("e2e_wiring_m3a", "R2 约 20 秒译音句内无断续（loopback_analysis 同口径）"),
    "metrics-parity": ("e2e_metrics_parity", "Rust/Python 度量口径对拍"),
    "speak-chain": ("e2e_speak", "发言链路整句 wav 内容/时长（已有）"),
    "closed-loop": ("e2e_closed_loop", "无设备闭环自测（已有）"),
}
# 默认 L2 跑仓库里**全部** `e2e_*.rs`（E-01：不再维护白名单，新增测试文件自动纳入）。
L2_GLOB = "apps/desktop/src-tauri/tests/e2e_*.rs"


def l2_binaries() -> list[str]:
    root = E2E.parents[1]
    return sorted(p.stem for p in root.glob(L2_GLOB))


def scenarios_in(dirname: str, level: str) -> list[dict]:
    out = []
    for f in sorted((E2E / dirname).glob("test_*.py")):
        tree = ast.parse(f.read_text())
        for fn in ast.walk(tree):
            if not isinstance(fn, ast.FunctionDef):
                continue
            for dec in fn.decorator_list:
                if isinstance(dec, ast.Call) and getattr(dec.func, "attr", "") == "scenario" and dec.args:
                    doc = (ast.get_docstring(fn) or "").splitlines()
                    out.append({"id": ast.literal_eval(dec.args[0]), "level": level, "where": f"{f.name}::{fn.name}", "desc": doc[0] if doc else ""})
    return out


def l3_scenarios() -> list[dict]:
    return scenarios_in("l3", "l3")


def l4_scenarios() -> list[dict]:
    return scenarios_in("l4", "l4")


def all_scenarios() -> list[dict]:
    rows = [{"id": k, "level": "l2", "where": v[0], "desc": v[1]} for k, v in L2.items()]
    rows += l3_scenarios()
    rows += l4_scenarios()
    rows.insert(0, {"id": "(l1)", "level": "l1", "where": "tests/e2e/l1/", "desc": "度量库/阈值/报告/预检单测（纯 Python，无设备）"})
    return rows


def render(level: str = "all") -> str:
    rows = all_scenarios()
    if level != "all":
        rows = [r for r in rows if r["level"] == level]
    lines = ["层级  场景            位置                                       说明"]
    for r in rows:
        lines.append(f"{r['level']:<5} {r['id']:<15} {r['where']:<42} {r['desc']}")
    return "\n".join(lines)


def selectable_ids() -> list[str]:
    """`--scenario` 可选值：每个场景 id + 其编号族（`M4-a` → `M4`）。

    族前缀让一条命令能跑完整张卡（`--scenario M4` = M4-a + M4-b、`--scenario M5` = M5-a + M5-b）；
    pytest 侧用同样的前缀规则筛选（conftest.py `--e2e-scenario`）。
    """
    out: list[str] = []
    for r in all_scenarios():
        if r["level"] == "l1":
            continue
        out.append(r["id"])
        head, sep, tail = r["id"].rpartition("-")
        # 只把 `<卡>-<字母>`（M4-a、M5-b…）收成族，避免把 `speak-chain` 之类收成 `speak`。
        if sep and len(tail) == 1 and tail.isalpha():
            out.append(head)
    return list(dict.fromkeys(out))


def main(argv: list[str]) -> int:
    if argv[:1] == ["--l2-binary"] and len(argv) == 2:
        print(L2[argv[1]][0] if argv[1] in L2 else "")
        return 0
    if argv[:1] == ["--ids"]:
        print(" ".join(selectable_ids()))
        return 0
    level = "all"
    if "--level" in argv:
        i = argv.index("--level")
        if i + 1 < len(argv):
            level = argv[i + 1]
    print(render(level))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
