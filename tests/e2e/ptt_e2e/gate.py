"""发布门禁：打 DMG（`scripts/build-dmg.sh --pack recommended`）前检查 e2e 证据。

规则（见 `tests/e2e/README.md`）：
  1. 存在“同一 git sha”的报告，且 L1 与 L2 用例都有、均无 FAIL/ERROR；
  2. 24 小时内存在 L3 报告：至少一个 L3 用例是 PASS 或 RECORDED（标定期），且无 FAIL/ERROR；全 SKIP 不算通过（= 未验证）。
引导期：`.cache/e2e/` 下从未出现过非 SKIP 的 L3 用例（还没人授权跑过）→ 只警告、不阻断（状态 `bootstrap`）；
一旦有过一次真实 L3 记录，之后自动转为强制。显式跳过：build-dmg.sh --allow-e2e-stale。
`scripts/release.sh` 的“同提交 L1+L2”门禁走 `--l12-only`（只看 `l12_ok`，不要求 L3），判据与 `evaluate` 同一份实现。
退出码：0 通过/引导期；1 不通过。纯标准库（可在无 venv 时由 shell 直接调用）。
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from pathlib import Path

# PTT_E2E_RUNS 仅供测试指向临时报告目录；正常运行时是仓库的 .cache/e2e/。
RUNS = Path(os.environ.get("PTT_E2E_RUNS") or (Path(__file__).resolve().parents[3] / ".cache" / "e2e"))
L3_MAX_AGE_S = 24 * 3600


def _git_sha() -> str:
    # 提交 sha 取自仓库根（__file__ 固定），不随 PTT_E2E_RUNS（测试用的报告目录）变化。
    try:
        return subprocess.run(["git", "-C", str(Path(__file__).resolve().parents[3]), "rev-parse", "HEAD"],
                              capture_output=True, text=True, check=True).stdout.strip()
    except Exception:  # noqa: BLE001
        return "unknown"


def _reports(runs: Path) -> list[tuple[float, dict | None]]:
    """`(mtime, 报告)`，按新到旧；读不出来的报告保留为 `(mtime, None)`，由 `evaluate` 显式判失败（E-18）。"""
    out: list[tuple[float, dict | None]] = []
    for p in runs.glob("*/report.json"):
        try:
            mtime = p.stat().st_mtime
        except OSError:
            continue
        try:
            out.append((mtime, json.loads(p.read_text())))
        except (OSError, json.JSONDecodeError):
            out.append((mtime, None))
    return sorted(out, key=lambda t: -t[0])


def _bad(cases: list[dict]) -> list[dict]:
    return [c for c in cases if c["status"] in ("FAIL", "ERROR")]


def l12_ok(runs: Path = RUNS, sha: str | None = None) -> tuple[bool, str]:
    """同一提交的最新一份含 L1/L2 报告里，L1 与 L2 都有且无 FAIL/ERROR。

    `scripts/release.sh` 用它做“同提交 L1+L2 报告存在”的门禁；与 `evaluate` 的 L1/L2 判据同一份实现。
    """
    sha = sha or _git_sha()
    # 同一提交只认**最新一份含 L1/L2 的证据报告**：更新的失败报告不能被更旧的通过报告盖住；
    # 其后单跑 L3 产生的报告（只有 l3 用例）不参与 L1/L2 判定。
    same = next(((mt, r) for mt, r in _reports(runs)
                 if r and r.get("git_sha") == sha
                 and any(c["level"] in ("l1", "l2") for c in r["cases"])), None)
    if same is None:
        return False, f"没有同一提交（{sha[:10]}）的 L1+L2 报告：跑 bash scripts/e2e.sh --level all（一次跑完 L1+L2+L3，写进同一份 report.json）"
    r = same[1]
    l1 = [c for c in r["cases"] if c["level"] == "l1"]
    l2 = [c for c in r["cases"] if c["level"] == "l2"]
    if l1 and l2 and not _bad(l1 + l2):
        return True, f"同提交（{sha[:10]}）L1+L2 报告通过"
    return False, f"同一提交（{sha[:10]}）的最新 L1+L2 报告缺失、无 L1/L2 用例或有 FAIL/ERROR：跑 bash scripts/e2e.sh --level all"


def evaluate(runs: Path = RUNS, sha: str | None = None, now: float | None = None) -> tuple[str, list[str]]:
    """返回 (状态, 说明行)；状态 ∈ ok | bootstrap | fail。"""
    sha, now = sha or _git_sha(), now or time.time()
    reps = _reports(runs)
    msgs: list[str] = []
    corrupt = reps and reps[0][1] is None
    if corrupt:
        msgs.append("最新的 report.json 已损坏（读不出 JSON）：不能退回旧报告判绿，请重跑 bash scripts/e2e.sh")
    ever_l3 = any(c["level"] == "l3" and c["status"] != "SKIP" for _, r in reps if r for c in r["cases"])
    ok12, l12_msg = l12_ok(runs, sha)
    if not ok12:
        msgs.append(l12_msg)
    ok3 = False
    for mtime, r in reps:
        if r is None or now - mtime > L3_MAX_AGE_S:
            continue
        l3 = [c for c in r["cases"] if c["level"] == "l3"]
        if any(c["status"] in ("PASS", "RECORDED") for c in l3) and not _bad(l3):
            ok3 = True
            break
    if not ok3:
        msgs.append("24 小时内没有通过的 L3 报告（全 SKIP 不算通过）：授权后跑 bash scripts/e2e.sh --level l3；缺什么看 bash scripts/e2e-doctor.sh")
    if corrupt:
        return "fail", msgs
    if ok12 and ok3:
        return "ok", ["e2e 门禁通过（同提交最新 L1+L2 通过，24 小时内 L3 通过）"]
    if not ever_l3:
        return "bootstrap", ["e2e 门禁引导期：还没有过任何真实 L3 记录，本次只警告不阻断（授权并跑通一次 L3 后自动转为强制）"] + msgs
    return "fail", msgs


def main(argv: list[str]) -> int:
    if "--l12-only" in argv:
        ok, msg = l12_ok()
        print(msg, file=sys.stdout if ok else sys.stderr)
        print(f"gate={'ok' if ok else 'fail'}")
        return 0 if ok else 1
    status, msgs = evaluate()
    for m in msgs:
        print(("警告：" if status != "ok" else "") + m, file=sys.stderr if status != "ok" else sys.stdout)
    print(f"gate={status}")
    return 1 if status == "fail" else 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
