"""汇总：把各层的分报告（pytest 的 report-<层>.json、nextest 的 junit.xml）合并成 `report.json` + `report.md`。

用法（scripts/e2e.sh 内部调用）：
    python -m ptt_e2e.aggregate <run_dir> [--junit <junit.xml>]... [--level all] [--expect l1,l2] [--thresholds <toml>]
"""

from __future__ import annotations

import json
import sys
import time
import xml.etree.ElementTree as ET
from pathlib import Path

from . import levels, report
from .thresholds import Thresholds


def pending_over_limit(thresholds: Thresholds) -> str | None:
    """E-07：pending 项占比超限时返回给 aggregate 的报错文案（否则 None）。

    pending 只会让用例停在 RECORDED（= 不判定）；如果占比不受限，加几行配置就能让整份报告没有 FAIL。
    """
    pr = thresholds.pending_report()
    if not pr["over_limit"]:
        return None
    return (f"pending 项 {pr['count']}/{pr['total']} = {pr['ratio']:.0%} 超过上限 {pr['max_ratio']:.0%}："
            f"{'、'.join(pr['items'])}。下一步：修好这些项并从 thresholds.toml 删掉 pending，"
            "或按新格式重新登记（expires + tracking），不能靠改配置保持绿色")


def parse_junit(path: Path) -> list[report.CaseResult]:
    """nextest junit → L2 用例（每个 testcase 一条；failure/error → FAIL，skipped → SKIP）。"""
    out: list[report.CaseResult] = []
    root = ET.parse(path).getroot()
    for tc in root.iter("testcase"):
        name = f"{tc.get('classname', '')}::{tc.get('name', '')}".strip(":")
        c = report.CaseResult(id=name, level="l2", duration_s=float(tc.get("time") or 0))
        if tc.find("failure") is not None or tc.find("error") is not None:
            c.status = "FAIL"
            node = tc.find("failure") if tc.find("failure") is not None else tc.find("error")
            c.notes.append((node.get("message") or "")[:300])
        elif tc.find("skipped") is not None:
            c.status = report.SKIP
            c.skip_reasons = ["被 nextest 跳过"]
        else:
            c.status = "PASS"
        out.append(c)
    return out


def case_from_dict(d: dict) -> report.CaseResult:
    from .thresholds import Verdict
    c = report.CaseResult(id=d["id"], level=d["level"], status=d["status"], duration_s=d.get("duration_s", 0.0),
                          values=d.get("values", {}), notes=d.get("notes", []), skip_reasons=d.get("skip_reasons", []),
                          evidence=d.get("evidence", {}), performance=d.get("performance", {}))
    c.verdicts = [Verdict(**v) for v in d.get("verdicts", [])]
    return c


def aggregate(run_dir: Path, junit: Path | list[Path] | None = None, level: str = "all",
              expect: list[str] | None = None, thresholds: Thresholds | None = None,
              git_sha: str | None = None) -> dict:
    """合并各层分报告。`expect` 声明本次**应该**跑过的层（如 ["l1","l2","l3"]）；
    缺任何一层就抛 ValueError（E-06：pytest 收集到 0 个用例时退出码 5，不能让整层静默消失还判绿）。
    `junit` 可以是一份，也可以是多份（CI 的 ci/realtime 两个 profile 各一份）；两份里出现同一用例 ID
    即报错——重叠意味着同一批用例被算了两遍。
    E-07：`pending` 项占比超过 `policy.pending_max_ratio` 时同样抛 ValueError（不能让改配置把门禁变绿）。
    `level` 与运行用同一套层选择（`ptt_e2e.levels`）：`l1,l2` 合法，含 L4 的组合与未知层抛 ValueError。"""
    try:
        ids = levels.parse(level)
    except levels.LevelError as e:
        raise ValueError(str(e)) from e
    level = "all" if level.strip() == "all" else ",".join(ids)
    over = pending_over_limit(thresholds if thresholds is not None else Thresholds.load())
    if over:
        raise ValueError(over)
    cases: list[report.CaseResult] = []
    started = time.time()
    env: dict = {}
    found: set[str] = set()
    for p in sorted(run_dir.glob("report-*.json")):
        # E-18：损坏的分报告不能跳过（更不能退回旧报告判绿），也不能把异常原样抛给用户。
        try:
            d = json.loads(p.read_text())
        except (OSError, json.JSONDecodeError) as e:
            raise ValueError(
                f"{p.name} 已损坏（读不出 JSON：{e}）：不能跳过损坏的分报告，也不能退回旧报告判绿；"
                "请重跑 bash scripts/e2e.sh"
            ) from e
        # E-06：某层 0 用例 = 什么都没验证（pytest 收集不到用例时退出码 5），不能并入绿报告。
        if not isinstance(d, dict) or not isinstance(d.get("cases"), list) or not d["cases"]:
            raise ValueError(
                f"{p.name} 里有 0 个用例：这一层什么都没验证，不能当作通过；"
                "请检查 pytest 收集/筛选条件后重跑（退出码 5 = 一个用例都没收集到）"
            )
        found.add(p.stem.removeprefix("report-"))
        started = min(started, time.mktime(time.strptime(d["started_at"][:19], "%Y-%m-%dT%H:%M:%S"))) if d.get("started_at") else started
        env.update(d.get("env", {}))
        cases += [case_from_dict(c) for c in d["cases"]]
    junits = [junit] if isinstance(junit, (str, Path)) else list(junit or [])
    seen_junit: dict[str, Path] = {}
    for p in junits:
        p = Path(p)
        try:
            l2_cases = parse_junit(p)
        except ET.ParseError as e:
            raise ValueError(f"{p.name} 已损坏（读不出 junit XML：{e}）：请重跑 bash scripts/e2e.sh") from e
        except OSError as e:
            raise ValueError(f"{p} 读不出（{e}）：请检查 junit 路径后重跑") from e
        if not l2_cases:
            raise ValueError(f"{p.name} 里解析出 0 个用例：L2 什么都没验证，不能当作通过；请检查 nextest 的筛选条件")
        for c in l2_cases:
            # 两份 junit 里出现同一用例 = 同一批用例被算了两遍，报告里的数量不再可信。
            if c.id in seen_junit:
                raise ValueError(f"用例 {c.id} 同时出现在 {seen_junit[c.id].name} 与 {p.name}：两份 junit 不能重叠")
            seen_junit[c.id] = p
        cases += l2_cases
        found.add("l2")
    if expect:
        missing = [x for x in expect if x not in found]
        if missing:
            raise ValueError(f"缺少层的分报告：{', '.join(missing)}（声明的层没跑出结果，不能当作通过）")
    rep = report.build(cases, level=level, started_at=started, env=env, git_sha=git_sha)
    report.write(rep, run_dir)
    return rep


def main(argv: list[str]) -> int:
    if not argv:
        print("用法：python -m ptt_e2e.aggregate <run_dir> [--junit <xml>]... [--level all] [--expect l1,l2,l3]"
              " [--thresholds <thresholds.toml>]", file=sys.stderr)
        return 2
    run_dir, junits, level, expect, thresholds = Path(argv[0]), [], "all", None, None
    i = 1
    while i < len(argv):
        if argv[i] == "--junit":
            junits.append(Path(argv[i + 1])); i += 2
        elif argv[i] == "--level":
            level = argv[i + 1]; i += 2
        elif argv[i] == "--expect":
            expect = [x.strip() for x in argv[i + 1].split(",") if x.strip()]; i += 2
        elif argv[i] == "--thresholds":
            thresholds = Path(argv[i + 1]); i += 2
        else:
            print(f"未知参数 {argv[i]}", file=sys.stderr)
            return 2
    try:
        rep = aggregate(run_dir, junits or None, level, expect,
                        Thresholds.load(thresholds) if thresholds is not None else None)
    except ValueError as e:
        print(f"[e2e] 汇总失败：{e}", file=sys.stderr)
        return 1
    s = rep["summary"]
    print(f"[e2e] 汇总：通过 {s['pass']}｜失败 {s['fail']}｜出错 {s['error']}｜只记录 {s['recorded']}｜跳过(未验证) {s['skip']}")
    print(f"[e2e] 报告：{run_dir / 'report.md'}")
    return report.exit_code(rep)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
