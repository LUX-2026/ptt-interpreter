"""e2e 层的机器 id、可读名称与 `--level` 选择解析：唯一真源。

机器 id（`l1`…`l4`）出现在 report.json、junit 与脚本参数里，**不改**；可读名称只用于报告标题、
`--list`、`--help` 与文档。`scripts/e2e.sh`、`ptt_e2e.catalog`、`ptt_e2e.aggregate` 都从这里取值，
层选择只解析一次。

规则：
- `all`：跑 l1 + l2 + l3（**永不包含 l4**）；`--list --level all` 列出全部四层。
- 单跑或组合计算层（`l1,l2`）都可以；含 L4 的组合直接拒绝——它联网、可能计费、可能出声，
  只能单独 `--level l4`（且需 `PTT_E2E_CLOUD=1`）。
- 返回顺序固定为 l1 → l2 → l3 → l4，重复项去掉。
"""

from __future__ import annotations

import sys

ORDER = ("l1", "l2", "l3", "l4")
NAMES = {
    "l1": "度量与基础设施单测",
    "l2": "Rust 装配测试",
    "l3": "真实设备端到端",
    "l4": "真实外联层",
}
COMPUTED = ("l1", "l2")  # 无设备、无联网的计算层
CLOUD = "l4"
RUN_ALL = ("l1", "l2", "l3")
LIST_ALL = ORDER


class LevelError(ValueError):
    """层选择不合格（未知层、空层、L4 与其它层组合）；由调用方转成用法错误。"""


def name(level: str) -> str:
    """`l1` → `度量与基础设施单测`；未知值原样返回（旧报告不因层名缺失而崩）。"""
    return NAMES.get(level, level)


def label(level: str) -> str:
    """单个层的可读标题：`l1` → `L1 度量与基础设施单测`。"""
    return f"{level.upper()} {name(level)}" if level in NAMES else level


def parse(selection: str, *, for_list: bool = False) -> list[str]:
    """`--level` 选择 → 规范化 id 列表；不合格抛 `LevelError`（消息里写清下一步）。"""
    raw = (selection or "").strip()
    if not raw:
        raise LevelError("--level 没有给值：可选 l1、l2、l3、l4、它们的组合（如 l1,l2）或 all")
    if raw == "all":
        return list(LIST_ALL if for_list else RUN_ALL)
    ids = [x.strip() for x in raw.split(",")]
    if any(not x for x in ids):
        raise LevelError(f"--level {selection!r} 里有空的层：用逗号分隔，像 `l1,l2`，不要多余逗号")
    unknown = [x for x in ids if x not in NAMES]
    if unknown:
        raise LevelError(f"--level 不认识 {', '.join(unknown)}：可选 l1、l2、l3、l4 或 all（--help 看每层是什么）")
    picked = set(ids)
    if CLOUD in picked and len(picked) > 1:
        raise LevelError(
            f"--level {raw}：真实外联层（L4）不能和其它层组合——它联网、可能计费、可能出声，"
            "只能单独跑 `--level l4`（并设置 PTT_E2E_CLOUD=1）"
        )
    return [lv for lv in ORDER if lv in picked]


def title(selection: str) -> str:
    """层选择的标题：`l1,l2` → `L1 度量与基础设施单测 + L2 Rust 装配测试`。

    认不出的层（历史报告里的自由文本）原样返回，不抛错。
    """
    try:
        ids = parse(selection)
    except LevelError:
        return selection
    return " + ".join(label(lv) for lv in ids)


def main(argv: list[str]) -> int:
    if len(argv) != 2 or argv[0] not in ("--run", "--list"):
        print("用法：python -m ptt_e2e.levels (--run|--list) <层选择>", file=sys.stderr)
        return 2
    try:
        print(",".join(parse(argv[1], for_list=argv[0] == "--list")))
    except LevelError as e:
        print(f"[e2e] {e}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
