"""场景目录（`scripts/e2e.sh --list`）：用标准库 ast 扫描 l3/、l4/ 下带 `@pytest.mark.scenario("ID")` 的用例 + 静态的 L1/L2 清单。

纯标准库（无 venv 也能 --list）。加新场景只需在用例上打 `scenario` 标记并写好 docstring 第一行，本目录自动出现。
`--level` 与运行用同一套选择（`ptt_e2e.levels`）：`l1,l2` 只列这两层；`l4` 只列 e2e L4（真实外联层）；
`all` 列出全部层级（含 L4），但不会执行任何用例。
"""

from __future__ import annotations

import ast
import sys
import unicodedata
from pathlib import Path

from . import levels

E2E = Path(__file__).resolve().parents[1]

# L2：现有 Rust 装配测试（scenario → cargo 测试二进制）。新增 L2 用例把二进制名加进来。
L2 = {
    "M3-a": ("e2e_wiring_m3a", "M3-a 确认窗文本 + 发送后整句译音写入虚拟麦（全 fake）"),
    "R2": ("e2e_wiring_m3a", "R2 约 20 秒译音句内无断续（loopback_analysis 同口径）"),
    "metrics-parity": ("e2e_metrics_parity", "Rust/Python 度量口径对拍"),
    "speak-chain": ("e2e_speak", "发言链路整句 wav 内容/时长（已有）"),
    "closed-loop": ("e2e_closed_loop", "无设备闭环自测（已有）"),
    "MT-1": ("e2e_wiring_minutes_topic", "MT-1 合法 open 落库，minutes_get.topics[0].title 非空且逐字一致"),
    "MT-2": ("e2e_wiring_minutes_topic", "MT-2 重启后同场话题仍在且只有一个，下一轮 update 不改写 started_at"),
    "MT-3": ("e2e_wiring_minutes_topic", "MT-3 非法 topics/open 标题保留上一轮，不报错、不加 fail_streak"),
    "MT-4": ("e2e_wiring_minutes_topic", "MT-4 纪要关闭时不写话题，打开后从下一轮开始"),
    "MT-5": ("e2e_wiring_minutes_topic", "MT-5 本轮新建条目挂到当前话题；无话题导出仍走扁平分组"),
    "MT-6": ("e2e_wiring_minutes_topic", "MT-6 真实装配 compose 接线，先 open 再 update 只改同一条话题"),
    "MT-7": ("e2e_wiring_minutes_topics", "MT-7 多话题分组：条目挂在所属话题下，未归属单独成组"),
    "MT-8": ("e2e_wiring_minutes_topics", "MT-8 用户改名：3 轮不覆盖、重启仍在、user_edited=true、summary 可更新"),
    "MT-9": ("e2e_wiring_minutes_topics", "MT-9 删除话题条目变未归类；删条目后话题无悬空 id"),
    "MT-10": ("e2e_wiring_minutes_topics", "MT-10 会议标题：16 字接受、17 字拒绝、空恢复默认、导出使用"),
    "MT-11": ("e2e_wiring_minutes_topics", "MT-11 导出 md/txt 与共享 fixture 逐字一致，未归属排最后（Rust 与 TS 两端对拍）"),
    "MT-12": ("e2e_wiring_minutes_topics", "MT-12 13 个话题合并最旧两个，条目数不变"),
    "MT-13": ("e2e_wiring_minutes_topics", "MT-13 纪要关闭：enabled=false 且不写库"),
    "AC3-a": ("e2e_wiring_speaker_labels", "AC3-a 假 diar 延迟 3 s：定稿不等待标注，晚到只补 speaker patch"),
    "AC3-f": ("e2e_wiring_speaker_labels", "AC3-f 开启说话人区分时两句各自成行（不合并、不暂缓）"),
}
# L2 里的 TS 侧对拍：scenario → Vitest 规格文件。MT-11 的 Rust 与 TS 读同一份 fixture
# （crates/minutes/tests/fixtures/minutes_export_topics.json），只跑 Rust 端会让 TS 侧漂移不被发现，
# 所以 `run_l2` 会把这些规格一起跑。
L2_VITEST = {
    "MT-11": ("src/lib/export/export.test.ts",),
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


def _width(s: str) -> int:
    """终端显示宽度：CJK 全角字符占两列（否则可读层名一列会让整个表错位）。"""
    return sum(2 if unicodedata.east_asian_width(ch) in ("W", "F") else 1 for ch in s)


def _pad(s: str, n: int) -> str:
    return s + " " * max(0, n - _width(s))


def render(level: str = "all") -> str:
    """按层选择渲染场景表；`层` 列是机器 id，`名称` 列给可读层名。"""
    sel = levels.parse(level, for_list=True)
    rows = [r for r in all_scenarios() if r["level"] in sel]
    lines = [f"{_pad('层', 4)}{_pad('名称', 24)}{_pad('场景', 16)}{_pad('位置', 42)}说明"]
    for r in rows:
        lines.append(f"{_pad(r['level'], 4)}{_pad(levels.name(r['level']), 24)}"
                     f"{_pad(r['id'], 16)}{_pad(r['where'], 42)}{r['desc']}")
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


def l2_vitest(scenarios: list[str] | None = None) -> list[str]:
    """L2 场景对应的 Vitest 规格（`all`/缺省 = 全部）。"""
    keys = L2_VITEST.keys() if not scenarios or "all" in scenarios else (s for s in scenarios if s in L2_VITEST)
    out: list[str] = []
    for k in keys:
        for spec in L2_VITEST[k]:
            if spec not in out:
                out.append(spec)
    return out


def main(argv: list[str]) -> int:
    if argv[:1] == ["--l2-binary"] and len(argv) == 2:
        print(L2[argv[1]][0] if argv[1] in L2 else "")
        return 0
    if argv[:1] == ["--l2-vitest"]:
        scenarios = None if len(argv) < 2 else [s for s in argv[1].split(",") if s]
        print("\n".join(l2_vitest(scenarios)))
        return 0
    if argv[:1] == ["--ids"]:
        print(" ".join(selectable_ids()))
        return 0
    level = "all"
    if "--level" in argv:
        i = argv.index("--level")
        if i + 1 < len(argv):
            level = argv[i + 1]
    try:
        print(render(level))
    except levels.LevelError as e:
        print(f"[e2e] {e}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
