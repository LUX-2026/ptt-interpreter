"""基线标定汇总：读 `.cache/e2e-baseline/<日期>/round-*/report.json`，按指标算样本统计。

用途（N-1040）：连续跑 ≥20 轮 L3 后，用它把各指标的 中位数/P95/最大值 一次列出来，
作为 `tests/e2e/thresholds.toml` 取阈值的依据（流程见 `tests/e2e/README.md`）。
纯标准库；不读音频、不联网。

CLI：
    PYTHONPATH=tests/e2e python3 -m ptt_e2e.calibration <基线目录> [--json 路径] [--md 路径]
    PYTHONPATH=tests/e2e python3 -m ptt_e2e.calibration --check <summary.json>   # 标定无效 → 退出码 3（A-07）
默认把 summary.json / summary.md 写进基线目录，并把 markdown 打到 stdout。
"""

from __future__ import annotations

import argparse
import json
import math
import re
import statistics
import sys
from collections import defaultdict
from pathlib import Path

BAD = ("FAIL", "ERROR")
ROUNDS_REQUIRED = 20  # 与 thresholds.toml `policy.baseline_runs_required` 一致
ROUND_RE = re.compile(r"^round-\d+$")  # 只认 round-01 这类轮次目录；round-01.broken 之类不算一轮


def _flatten_numbers(value):  # noqa: ANN001, ANN202
    """把标量/列表展开成有限数值；bool、字符串、dict 一律跳过（不是可标定的量）。"""
    if isinstance(value, bool):
        return
    if isinstance(value, (int, float)):
        if math.isfinite(value):
            yield float(value)
        return
    if isinstance(value, (list, tuple)):
        for x in value:
            yield from _flatten_numbers(x)


def load_rounds(root: Path) -> list[tuple[Path, dict | None]]:
    out: list[tuple[Path, dict | None]] = []
    for d in sorted(p for p in root.glob("round-*") if p.is_dir() and ROUND_RE.match(p.name)):
        p = d / "report.json"
        try:
            out.append((d, json.loads(p.read_text())))
        except (OSError, json.JSONDecodeError):
            out.append((d, None))
    return out


def percentile(xs: list[float], q: float) -> float:
    """最近秩法（nearest-rank），不插值：样本少时不会编出没出现过的数。"""
    s = sorted(xs)
    k = max(0, math.ceil(q * len(s)) - 1)
    return s[k]


def stats(xs: list[float]) -> dict:
    s = sorted(xs)
    return {
        "n": len(s),
        "min": s[0],
        "median": statistics.median(s),
        "p95": percentile(s, 0.95),
        "max": s[-1],
        "mean": statistics.fmean(s),
        "stdev": statistics.stdev(s) if len(s) > 1 else 0.0,
    }


def collect(root: Path) -> dict:
    """返回 {rounds, verdicts, values, failures}。

    verdicts：走 `thresholds.judge()` 的指标（阈值候选，按 name 分组；同一轮同一 name 可能多条，如逐句 CER）。
    values：用例自记的诊断数值（未进 thresholds.toml，如 recorded_wer），按 `<case>.<key>` 分组。
    """
    verdicts: dict[str, list[float]] = defaultdict(list)
    values: dict[str, list[float]] = defaultdict(list)
    rounds: list[dict] = []
    failures: list[dict] = []
    for d, rep in load_rounds(root):
        if rep is None:
            rounds.append({"round": d.name, "complete": False, "git_sha": None, "summary": {}, "cases": 0, "failed": []})
            continue
        cases = rep.get("cases") or []
        failed = [c.get("id", "?") for c in cases if c.get("status") in BAD]
        rounds.append({
            "round": d.name,
            "complete": True,
            "git_sha": rep.get("git_sha"),
            "summary": rep.get("summary") or {},
            "cases": len(cases),
            "failed": failed,
        })
        for c in cases:
            cid = c.get("id", "?")
            if c.get("status") in BAD:
                failures.append({
                    "round": d.name, "case": cid, "status": c.get("status"),
                    "notes": (c.get("notes") or [])[:1],
                })
                continue  # 失败/出错用例的数值不代表正常行为，不进基线统计（E-16）
            for v in c.get("verdicts") or []:
                name = v.get("name")
                val = v.get("value")
                if isinstance(name, str) and isinstance(val, (int, float)) and not isinstance(val, bool) and math.isfinite(val):
                    verdicts[name].append(float(val))
            for k, val in (c.get("values") or {}).items():
                for x in _flatten_numbers(val):
                    values[f"{cid}.{k}"].append(x)
    complete = [r for r in rounds if r["complete"]]
    shas = sorted({str(r["git_sha"]) for r in complete if r["git_sha"]})
    failed_rounds = sorted({str(f["round"]) for f in failures})
    reasons = []
    if len(complete) < ROUNDS_REQUIRED:
        reasons.append(f"完成 {len(complete)} 轮 < {ROUNDS_REQUIRED} 轮")
    if len(shas) > 1:
        reasons.append(f"git sha 不唯一（{', '.join(shas)}）")
    if failed_rounds:
        reasons.append(f"有失败/出错轮次：{', '.join(failed_rounds)}（先修好再标定，失败轮不能当基线）")
    return {
        "rounds": rounds,
        "calibration": {
            "rounds_required": ROUNDS_REQUIRED,
            "rounds_complete": len(complete),
            "git_shas": shas,
            "failed_rounds": failed_rounds,
            "valid": not reasons,
            "reason": "；".join(reasons),
        },
        "verdicts": {k: stats(v) for k, v in sorted(verdicts.items())},
        "values": {k: stats(v) for k, v in sorted(values.items())},
        "failures": failures,
    }


def _fmt(x: float) -> str:
    return f"{x:g}"


def _table(title: str, rows: dict[str, dict]) -> list[str]:
    if not rows:
        return []
    out = [f"### {title}", "", "| 指标 | n | min | 中位数 | P95 | max | 均值 | 标准差 |", "|---|---:|---:|---:|---:|---:|---:|---:|"]
    for name, s in rows.items():
        out.append(f"| `{name}` | {s['n']} | {_fmt(s['min'])} | {_fmt(s['median'])} | {_fmt(s['p95'])} | {_fmt(s['max'])} | {_fmt(s['mean'])} | {_fmt(s['stdev'])} |")
    out.append("")
    return out


def to_markdown(data: dict) -> str:
    rounds = data["rounds"]
    done = [r for r in rounds if r["complete"]]
    by_status: dict[str, int] = defaultdict(int)
    for r in done:
        for k, v in (r["summary"] or {}).items():
            by_status[k] += int(v)
    lines = [
        "# e2e L3 基线标定汇总", "",
        f"- 轮数：完成 {len(done)} / {len(rounds)}（未完成的轮次没有 report.json，标定不计）",
        f"- 用例状态合计：通过 {by_status.get('pass', 0)}｜失败 {by_status.get('fail', 0)}｜出错 {by_status.get('error', 0)}"
        f"｜只记录 {by_status.get('recorded', 0)}｜跳过 {by_status.get('skip', 0)}",
        f"- git：{sorted({r['git_sha'] for r in done if r['git_sha']}) or '—'}",
        "",
    ]
    cal = data.get("calibration")
    if cal:
        mark = "有效" if cal["valid"] else "**标定无效**"
        extra = f"（{cal['reason']}）" if cal.get("reason") else ""
        lines.append(f"- 标定{mark}：完成 {cal['rounds_complete']} / 需要 {cal['rounds_required']} 轮，"
                     f"git sha {cal['git_shas'] or '—'}{extra}")
        lines.append("")
    if data["failures"]:
        lines += ["## 失败/出错轮次", ""]
        for f in data["failures"]:
            note = f"（{f['notes'][0]}）" if f["notes"] else ""
            lines.append(f"- `{f['round']}` {f['case']}：{f['status']}{note}")
        lines.append("")
    lines += ["## 指标统计", ""]
    lines += _table("阈值判定项（thresholds.judge 记录的值）", data["verdicts"])
    lines += _table("诊断数值（用例自记，未进 thresholds.toml）", data["values"])
    return "\n".join(lines)


def write(data: dict, root: Path, md_path: Path | None = None, json_path: Path | None = None) -> tuple[Path, Path]:
    j = json_path or root / "summary.json"
    m = md_path or root / "summary.md"
    text = to_markdown(data)
    j.write_text(json.dumps(data, ensure_ascii=False, indent=1))
    m.write_text(text)
    return j, m


def check_summary(path: Path) -> tuple[bool, str]:
    """读 `summary.json` 判定标定是否有效；返回 (有效, 无效原因)。A-07：无效标定不得被当基线用。"""
    try:
        data = json.loads(Path(path).read_text())
    except (OSError, json.JSONDecodeError) as e:
        return False, f"读不出标定汇总 {path}：{e}"
    cal = data.get("calibration") if isinstance(data, dict) else None
    if not isinstance(cal, dict) or "valid" not in cal:
        return False, f"{path} 缺少 calibration.valid（旧版汇总或文件损坏）"
    if cal.get("valid") is True:
        return True, ""
    return False, str(cal.get("reason") or "汇总标记 calibration.valid=false 但没写原因")


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="汇总 e2e L3 基线轮次（见 tests/e2e/README.md）")
    ap.add_argument("root", type=Path, nargs="?", help="基线目录（内含 round-*/report.json）")
    ap.add_argument("--check", type=Path, default=None, help="只检查已有 summary.json 是否有效（无效退出码 3）")
    ap.add_argument("--json", type=Path, default=None, help="summary.json 路径（缺省 <root>/summary.json）")
    ap.add_argument("--md", type=Path, default=None, help="summary.md 路径（缺省 <root>/summary.md）")
    args = ap.parse_args(argv)
    if args.check is not None:
        ok, why = check_summary(args.check)
        if ok:
            print(f"[baseline] 标定有效：{args.check}")
            return 0
        print(f"失败：本次标定无效——{why}", file=sys.stderr)
        print("下一步：按上面的原因补齐轮次/统一 git sha/修好失败用例后重跑 bash scripts/e2e-baseline.sh"
              "（已完成的轮次会自动跳过），或加 --summary-only 只重算汇总。不要把无效汇总当作阈值依据。",
              file=sys.stderr)
        return 3
    if args.root is None:
        ap.error("需要基线目录（或 --check <summary.json>）")
    if not args.root.is_dir():
        print(f"失败：目录不存在 {args.root}", file=sys.stderr)
        return 2
    data = collect(args.root)
    j, m = write(data, args.root, args.md, args.json)
    print(to_markdown(data))
    print(f"[baseline] 汇总：{m}（JSON：{j}）", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
