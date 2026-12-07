"""发布门禁：打 DMG（`scripts/build-dmg.sh --pack recommended`）前检查 e2e 证据。

规则（见 `tests/e2e/README.md`）：
  1. 存在“同一 git sha”的报告，且 L1 与 L2 用例都有、均无 FAIL/ERROR；
  2. 24 小时内存在 L3 报告：至少一个 L3 用例是 PASS 或 RECORDED（标定期），且无 FAIL/ERROR；全 SKIP 不算通过（= 未验证）。
引导期：`.cache/e2e/` 下从未出现过非 SKIP 的 L3 用例（还没人授权跑过）→ 缺 L3 只警告、不阻断（状态 `bootstrap`）；
同提交的 L1/L2 有 FAIL/ERROR 时引导期不豁免，照样失败。一旦有过一次真实 L3 记录，之后自动转为强制。
显式跳过计算证据：build-dmg.sh --allow-e2e-unverified。
发布构建（`build-dmg.sh --e2e-ci-evidence <dir>`）读同一提交的 CI 产物，用 `--ci` 重算 L1/L2，再按上面的规则判门禁。
`scripts/release.sh` 的“同提交 L1+L2”门禁走 `--l12-only`（只看 `l12_ok`，不要求 L3），判据与 `evaluate` 同一份实现。
`--ci` 是给 CI 用的机械模式：输入全部显式给出（sha、L1 分报告、按组给出的 junit、期望清单），
不扫描目录、不回退旧报告，任何缺失/损坏/数量不足都判失败（见 `tests/e2e/ci-expectations.toml`）。
退出码：0 通过/引导期；1 不通过；2 用法错误。纯标准库（可在无 venv 时由 shell 直接调用）。
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import time
import xml.etree.ElementTree as ET
from pathlib import Path

from . import report
from .aggregate import case_from_dict, parse_junit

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


def _same_sha_l12(runs: Path, sha: str) -> list[dict] | None:
    """同一提交最新一份含 L1/L2 的用例；一份都没有时为 None（= 没有证据，而不是证据坏了）。"""
    for _, r in _reports(runs):
        if r and r.get("git_sha") == sha:
            cases = [c for c in r["cases"] if c["level"] in ("l1", "l2")]
            if cases:
                return cases
    return None


def l12_ok(runs: Path = RUNS, sha: str | None = None) -> tuple[bool, str]:
    """同一提交的最新一份含 L1/L2 报告里，L1 与 L2 都有且无 FAIL/ERROR。

    `scripts/release.sh` 用它做“同提交 L1+L2 报告存在”的门禁；与 `evaluate` 的 L1/L2 判据同一份实现。
    """
    sha = sha or _git_sha()
    reps = _reports(runs)
    # E-18：最新一份读不出来时直接失败，不能跳过它、拿更旧的通过报告顶上（与 evaluate 同口径）。
    if reps and reps[0][1] is None:
        return False, "最新的 report.json 已损坏（读不出 JSON）：不能退回旧报告判绿，请重跑 bash scripts/e2e.sh"
    # 同一提交只认**最新一份含 L1/L2 的证据报告**：更新的失败报告不能被更旧的通过报告盖住；
    # 其后单跑 L3 产生的报告（只有 l3 用例）不参与 L1/L2 判定。
    same = next(((mt, r) for mt, r in reps
                 if r and r.get("git_sha") == sha
                 and any(c["level"] in ("l1", "l2") for c in r["cases"])), None)
    if same is None:
        return False, f"没有同一提交（{sha[:10]}）的 L1+L2 报告：跑 bash scripts/e2e.sh --level l1,l2（一次跑完两层，写进同一份 report.json；真实设备层另跑 --level l3）"
    r = same[1]
    l1 = [c for c in r["cases"] if c["level"] == "l1"]
    l2 = [c for c in r["cases"] if c["level"] == "l2"]
    if l1 and l2 and not _bad(l1 + l2):
        return True, f"同提交（{sha[:10]}）L1+L2 报告通过"
    return False, f"同一提交（{sha[:10]}）的最新 L1+L2 报告缺失、无 L1/L2 用例或有 FAIL/ERROR：跑 bash scripts/e2e.sh --level l1,l2"


def l3_ok(runs: Path = RUNS, now: float | None = None) -> tuple[bool, str]:
    """24 小时内有 L3 证据：至少一条 PASS/RECORDED 且无 FAIL/ERROR；全 SKIP 不算通过。

    `build-dmg.sh` 用它把真机层与 L1/L2 分开判：跳过计算证据（`--allow-e2e-unverified`）不能连真机层一起放过。
    """
    now = now or time.time()
    for mtime, r in _reports(runs):
        if r is None or now - mtime > L3_MAX_AGE_S:
            continue
        l3 = [c for c in r["cases"] if c["level"] == "l3"]
        if any(c["status"] in ("PASS", "RECORDED") for c in l3) and not _bad(l3):
            return True, "24 小时内 L3 报告通过"
    return False, "24 小时内没有通过的 L3 报告（全 SKIP 不算通过）：授权后跑 bash scripts/e2e.sh --level l3；缺什么看 bash scripts/e2e-doctor.sh"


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
    ok3, l3_msg = l3_ok(runs, now)
    if not ok3:
        msgs.append(l3_msg)
    if corrupt:
        return "fail", msgs
    if ok12 and ok3:
        return "ok", ["e2e 门禁通过（同提交最新 L1+L2 通过，24 小时内 L3 通过）"]
    if not ever_l3:
        # 引导期只豁免“还没有真实 L3 记录”。同提交的 L1/L2 证据坏了照样失败（上面的消息已写明哪条）；
        # 完全没有 L1/L2 证据时与“还没授权跑”同属引导期，只警告。
        if ok12 or _same_sha_l12(runs, sha) is None:
            return "bootstrap", ["e2e 门禁引导期：还没有过任何真实 L3 记录，本次只警告不阻断（授权并跑通一次 L3 后自动转为强制）"] + msgs
        return "fail", msgs
    return "fail", msgs


SHA_RE = re.compile(r"^[0-9a-f]{40}$")
BANDS = ("ci", "realtime")


class CiEvidenceError(ValueError):
    """`--ci` 的输入或证据不合格；与用法错误（退出 2）不同，它代表门禁失败（退出 1）。"""


def _ci_manifest(path: Path) -> tuple[int, int, list[str], list[str]]:
    # 延迟导入：非 --ci 的门禁仍要能在系统 python3（无 tomllib）上运行。
    try:
        import tomllib
    except ModuleNotFoundError as e:
        raise CiEvidenceError("--ci 需要 Python 3.11+（tomllib）；请用 CI 的 Python 或 tests/e2e 的 venv") from e
    try:
        data = tomllib.loads(path.read_text())
    except (OSError, tomllib.TOMLDecodeError) as e:
        raise CiEvidenceError(f"期望清单 {path} 读不出：{e}") from e
    l1, l2 = data.get("l1") or {}, data.get("l2") or {}
    try:
        l1_min, l2_min = l1["min_pass"], l2["min_pass"]
    except (KeyError, TypeError) as e:
        raise CiEvidenceError("期望清单缺少 l1.min_pass 或 l2.min_pass（正整数）") from e
    # bool 是 int 的子类，int("1.9") 也会截断：只接受真正的整数，否则 true / 1.9 都能把下限变成 1。
    if type(l1_min) is not int or type(l2_min) is not int or l1_min < 1 or l2_min < 1:
        raise CiEvidenceError("期望清单的 min_pass 必须是正整数（不能是布尔值或小数）")
    required: dict[str, list[str]] = {}
    for key in ("required_in_ci", "required_in_realtime"):
        value = l2.get(key, [])
        # 字符串会被逐字符迭代，每个字符几乎匹配所有用例 ID，等于没有要求。
        if not isinstance(value, list) or not all(isinstance(x, str) for x in value):
            raise CiEvidenceError(f"期望清单的 l2.{key} 必须是字符串数组")
        required[key] = value
    return l1_min, l2_min, required["required_in_ci"], required["required_in_realtime"]


def _ci_l1(path: Path, sha: str) -> list[report.CaseResult]:
    try:
        d = json.loads(path.read_text())
    except (OSError, json.JSONDecodeError) as e:
        raise CiEvidenceError(f"L1 报告 {path} 读不出：{e}") from e
    if not isinstance(d, dict) or not isinstance(d.get("cases"), list) or not d["cases"]:
        raise CiEvidenceError(f"L1 报告 {path} 里没有用例：什么都没验证，不能当作通过")
    if d.get("git_sha") != sha:
        raise CiEvidenceError(f"L1 报告的 git_sha={d.get('git_sha')!r} 与 --sha={sha} 不一致")
    out: list[report.CaseResult] = []
    for raw in d["cases"]:
        if not isinstance(raw, dict) or not raw.get("id"):
            raise CiEvidenceError(f"L1 报告里有无法识别的用例：{raw!r}")
        if raw.get("level") != "l1":
            raise CiEvidenceError(f"L1 报告里混入了 level={raw.get('level')!r} 的用例：{raw['id']}")
        out.append(case_from_dict(raw))
    return out


def _ci_junit(band: str, path: Path) -> list[report.CaseResult]:
    try:
        cases = parse_junit(path)
    except ET.ParseError as e:
        raise CiEvidenceError(f"{band} 的 junit {path} 已损坏：{e}") from e
    except OSError as e:
        raise CiEvidenceError(f"{band} 的 junit {path} 读不出：{e}") from e
    if not cases:
        raise CiEvidenceError(f"{band} 的 junit {path} 里解析出 0 个用例：这一组什么都没验证")
    return cases


def _ci_bad(cases: list[report.CaseResult]) -> list[str]:
    return [c.id for c in cases if c.status in ("FAIL", "ERROR")]


def _ci_require(band: str, cases: list[report.CaseResult], patterns: list[str]) -> None:
    # 只认 PASS：SKIP 说明用例没执行，而清单里的每条都代表“这一组确实跑到了它”。
    passed = [c.id for c in cases if c.status == "PASS"]
    missing = []
    for p in patterns:
        if any(re.search(p, i) for i in passed):
            continue
        seen = next((c.status for c in cases if re.search(p, c.id)), None)
        missing.append(f"{p}（{f'状态 {seen}' if seen else '没有这条用例'}）")
    if missing:
        raise CiEvidenceError(f"{band} 缺少清单要求的用例（正则匹配；只认 PASS）：{', '.join(missing)}")


def _ci_main(argv: list[str]) -> int:
    opts: dict[str, str] = {"--sha": "", "--run-dir": "", "--l1-report": "", "--manifest": ""}
    junits: list[tuple[str, Path]] = []
    i = 0
    while i < len(argv):
        a = argv[i]
        if a == "--junit":
            if i + 1 >= len(argv):
                print("[e2e] --junit 需要 <band>=<path>", file=sys.stderr)
                return 2
            band, sep, path = argv[i + 1].partition("=")
            if not sep or not band or not path:
                print(f"[e2e] --junit 的写法是 <band>=<path>，收到 {argv[i + 1]!r}", file=sys.stderr)
                return 2
            junits.append((band, Path(path)))
            i += 2
        elif a in opts:
            if i + 1 >= len(argv):
                print(f"[e2e] {a} 需要参数", file=sys.stderr)
                return 2
            opts[a] = argv[i + 1]
            i += 2
        else:
            print(f"[e2e] 未知参数 {a}", file=sys.stderr)
            return 2
    if not all(opts.values()) or not junits:
        print("用法：python -m ptt_e2e.gate --ci --sha <40 位 sha> --run-dir <目录> --l1-report <report-l1.json>"
              " --junit <band>=<path> [--junit ...] --manifest <ci-expectations.toml>", file=sys.stderr)
        return 2
    sha = opts["--sha"]
    if not SHA_RE.match(sha):
        print(f"[e2e] --sha 必须是 40 位十六进制提交 sha，收到 {sha!r}", file=sys.stderr)
        print("gate=fail")
        return 1
    try:
        l1_min, l2_min, req_ci, req_rt = _ci_manifest(Path(opts["--manifest"]))
        l1_cases = _ci_l1(Path(opts["--l1-report"]), sha)
        if bad := _ci_bad(l1_cases):
            raise CiEvidenceError(f"L1 有 {len(bad)} 条 FAIL/ERROR：{', '.join(bad[:5])}")
        l1_pass = sum(1 for c in l1_cases if c.status == "PASS")
        if l1_pass < l1_min:
            raise CiEvidenceError(f"L1 只有 {l1_pass} 条 PASS，低于清单下限 {l1_min}")
        bands: dict[str, list[report.CaseResult]] = {}
        seen: dict[str, str] = {}
        for band, path in junits:
            if band not in BANDS:
                raise CiEvidenceError(f"未知的 junit 组 {band!r}（只接受 {' / '.join(BANDS)}）")
            if band in bands:
                raise CiEvidenceError(f"junit 组 {band} 给了不止一份")
            cases = _ci_junit(band, path)
            for c in cases:
                # 两组出现同一用例 = 同一批用例被算了两遍，数量不再可信。
                if c.id in seen:
                    raise CiEvidenceError(f"用例 {c.id} 同时出现在 {seen[c.id]} 与 {band}：两组不能重叠")
                seen[c.id] = band
            bands[band] = cases
        if req_ci and "ci" not in bands:
            raise CiEvidenceError("清单要求 required_in_ci，但没有给 ci 的 junit")
        if req_rt and "realtime" not in bands:
            raise CiEvidenceError("清单要求 required_in_realtime，但没有给 realtime 的 junit")
        _ci_require("ci", bands.get("ci", []), req_ci)
        _ci_require("realtime", bands.get("realtime", []), req_rt)
        l2_cases = [c for band in BANDS for c in bands.get(band, [])]
        if bad := _ci_bad(l2_cases):
            raise CiEvidenceError(f"L2 有 {len(bad)} 条 FAIL/ERROR：{', '.join(bad[:5])}")
        l2_pass = sum(1 for c in l2_cases if c.status == "PASS")
        if l2_pass < l2_min:
            raise CiEvidenceError(f"L2 只有 {l2_pass} 条 PASS，低于清单下限 {l2_min}")
        rep = report.build(l1_cases + l2_cases, level="l1,l2", started_at=time.time(),
                           env={"gate": "ci"}, git_sha=sha)
        try:
            _, md = report.write(rep, Path(opts["--run-dir"]))
        except (TypeError, ValueError, KeyError) as e:
            # 证据字段被改坏（例如 duration_s 不是数字）：渲染失败要显式判失败，
            # 不能留下半份“通过”的 report.json。
            raise CiEvidenceError(f"证据无法渲染成报告（{e}）：请检查报告与 junit 是否被改动过") from e
    except CiEvidenceError as e:
        print(f"[e2e] 证据门禁失败：{e}", file=sys.stderr)
        print("gate=fail")
        return 1
    print(f"[e2e] 证据门禁通过：sha={sha[:12]}，L1 {l1_pass} 条，L2 {l2_pass} 条"
          f"（{' + '.join(sorted(bands))}）；报告 {md}")
    print("gate=pass")
    return 0


def main(argv: list[str]) -> int:
    if "--ci" in argv:
        return _ci_main([a for a in argv if a != "--ci"])
    if "--l12-only" in argv:
        ok, msg = l12_ok()
        print(msg, file=sys.stdout if ok else sys.stderr)
        print(f"gate={'ok' if ok else 'fail'}")
        return 0 if ok else 1
    if "--l3-only" in argv:
        ok, msg = l3_ok()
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
