"""L1：门禁自测——给判据喂固定好坏样本，坏样本必须变红、好样本必须变绿。

审计批次 7b：此前只有"正常路径"用例（值合法 → PASS / pending 过期 → FAIL），
没有"故意造坏样本看它是否报错"的自测；判据/度量自身写错（方向反了、阈值比较写成 <、
聚合对 RECORDED 的处理反了、标定 --check 永远退出 0）时整套验证仍可能是绿的。

这里每条坏样本都与一条好样本成对出现，防止"一律报错"的假绿。
聚合器的坏样本（缺层/分报告损坏/某层 0 用例/junit 空）走 **CLI**：退出码本身也是验收的一部分，
任何"失败但 exit 0"的路径都必须在这里红。
"""

from __future__ import annotations

import datetime as dt
import json
import os
import subprocess
import sys
import time
from pathlib import Path

import pytest

from ptt_e2e import aggregate, calibration, gate, report
from ptt_e2e.thresholds import FAIL, PASS, RECORDED, Thresholds

TODAY = dt.date(2026, 12, 1)
E2E_DIR = Path(__file__).resolve().parents[1]  # tests/e2e（ptt_e2e 的父目录）


# ---------------------------------------------------------------- thresholds.judge

def _le(value: float) -> Thresholds:
    """`<=` 方向：实测值不得超过 value。"""
    return Thresholds({"policy": {"record_only_until": "2026-01-01"},
                       "x": {"y": {"value": value, "op": "<=", "basis": "测试"}}}, today=TODAY)


def _ge(value: float) -> Thresholds:
    """`>=` 方向：实测值不得低于 value。"""
    return Thresholds({"policy": {"record_only_until": "2026-01-01"},
                       "x": {"y": {"value": value, "op": ">=", "basis": "测试"}}}, today=TODAY)


def test_judge_le_inside_is_pass_and_just_over_is_fail():
    t = _le(10.0)
    assert t.judge("x.y", 0.0).status == PASS      # 好样本：远低于上限
    assert t.judge("x.y", 10.0).status == PASS     # 好样本：恰好等于边界（<= 含等号）
    assert t.judge("x.y", 10.001).status == FAIL   # 坏样本：刚好越界必须红


def test_judge_ge_inside_is_pass_and_just_under_is_fail():
    t = _ge(10.0)
    assert t.judge("x.y", 100.0).status == PASS    # 好样本：远高于下限
    assert t.judge("x.y", 10.0).status == PASS     # 好样本：恰好等于边界（>= 含等号）
    assert t.judge("x.y", 9.999).status == FAIL    # 坏样本：刚好越界必须红


def test_judge_does_not_silently_reverse_direction():
    """方向被写反时好/坏样本会互换——这里固定两侧，方向反转即红。"""
    assert _le(10.0).judge("x.y", 1000.0).status == FAIL
    assert _ge(10.0).judge("x.y", -1000.0).status == FAIL


# ---------------------------------------------------------------- aggregate（汇总）

def _thresholds_ok() -> Thresholds:
    return Thresholds({"policy": {"record_only_until": "2026-01-01"}}, today=TODAY)


def _write_layer(run_dir: Path, level: str, status: str) -> None:
    c = report.CaseResult(f"{level}-case", level)
    c.status = status
    report.write(report.build([c], level=level, started_at=0), run_dir, stem=f"report-{level}")


def test_aggregate_all_green_passes(tmp_path: Path):
    for level in ("l1", "l2", "l3"):
        _write_layer(tmp_path, level, PASS)
    rep = aggregate.aggregate(tmp_path, None, "all", thresholds=_thresholds_ok())
    assert rep["summary"] == {"pass": 3, "fail": 0, "skip": 0, "recorded": 0, "error": 0}
    assert report.exit_code(rep) == 0


def test_aggregate_single_fail_is_not_a_pass(tmp_path: Path):
    _write_layer(tmp_path, "l1", PASS)
    _write_layer(tmp_path, "l2", FAIL)   # 坏样本：一条 FAIL 必须让汇总失败
    _write_layer(tmp_path, "l3", PASS)
    rep = aggregate.aggregate(tmp_path, None, "all", thresholds=_thresholds_ok())
    assert rep["summary"]["fail"] == 1
    assert report.exit_code(rep) == 1


def test_aggregate_recorded_is_not_counted_as_pass_but_does_not_fail(tmp_path: Path):
    """按实际代码：RECORDED 不进 PASS 数，但也不拦门禁（exit 0）；只有 FAIL/ERROR 才退出 1。"""
    _write_layer(tmp_path, "l1", PASS)
    _write_layer(tmp_path, "l2", PASS)
    _write_layer(tmp_path, "l3", RECORDED)
    rep = aggregate.aggregate(tmp_path, None, "all", thresholds=_thresholds_ok())
    assert rep["summary"]["recorded"] == 1
    assert rep["summary"]["pass"] == 2
    assert rep["summary"]["fail"] == 0
    assert report.exit_code(rep) == 0


# ------------------------------------------------ aggregate CLI（退出码即验收）

def _cli(run_dir: Path, *args: str) -> subprocess.CompletedProcess:
    env = dict(os.environ, PYTHONPATH=str(E2E_DIR))
    return subprocess.run([sys.executable, "-m", "ptt_e2e.aggregate", str(run_dir), *args],
                          capture_output=True, text=True, env=env, timeout=60)


def _thresholds_toml(tmp_path: Path, items: dict, **policy) -> Path:
    p = {"record_only_until": "2026-01-01"}
    p.update(policy)
    lines = ["[policy]"] + [f'{k} = "{v}"' if isinstance(v, str) else f"{k} = {v}" for k, v in p.items()]
    for group, entries in items.items():
        lines += ["", f"[{group}]"]
        for key, cfg in entries.items():
            kv = ", ".join(f'{k} = "{v}"' if isinstance(v, str) else f"{k} = {v}" for k, v in cfg.items())
            lines.append(f"{key} = {{ {kv} }}")
    path = tmp_path / "thresholds.toml"
    path.write_text("\n".join(lines) + "\n")
    return path


def test_cli_missing_layer_exits_nonzero(tmp_path: Path):
    """E-06：声明跑过的层没有分报告时，CLI 必须非零退出（不能合并出"少了几层"的绿报告）。"""
    _write_layer(tmp_path, "l1", PASS)
    r = _cli(tmp_path, "--expect", "l1,l2")
    assert r.returncode != 0, f"缺 l2 分报告却 exit 0：stdout={r.stdout!r}"
    assert "缺少层" in r.stderr and "l2" in r.stderr


def test_cli_corrupt_layer_report_is_an_explicit_failure(tmp_path: Path):
    """E-18：损坏的分报告不能被跳过，更不能拿别的层凑一份绿报告。"""
    _write_layer(tmp_path, "l1", PASS)
    (tmp_path / "report-l2.json").write_text("{ 这不是 JSON")
    r = _cli(tmp_path, "--expect", "l1,l2")
    assert r.returncode != 0, f"分报告损坏却 exit 0：stdout={r.stdout!r}"
    assert "损坏" in r.stderr and "report-l2.json" in r.stderr
    assert not (tmp_path / "report.json").exists(), "损坏时不得写出看似正常的 report.json"


def test_cli_empty_layer_report_is_not_a_pass(tmp_path: Path):
    """E-06：某层 0 用例 = 什么都没验证，不能并入绿报告。"""
    _write_layer(tmp_path, "l1", PASS)
    report.write(report.build([], level="l2", started_at=0), tmp_path, stem="report-l2")
    r = _cli(tmp_path, "--expect", "l1,l2")
    assert r.returncode != 0, f"l2 分报告 0 用例却 exit 0：stdout={r.stdout!r}"
    assert "0 个用例" in r.stderr and "report-l2.json" in r.stderr


def test_cli_empty_junit_is_not_a_pass(tmp_path: Path):
    """L2 的 junit 解析出 0 条 testcase 时同样不算通过（跑过 ≠ 验证过）。"""
    _write_layer(tmp_path, "l1", PASS)
    junit = tmp_path / "l2-junit.xml"
    junit.write_text('<testsuites><testsuite name="ptt-app"/></testsuites>')
    r = _cli(tmp_path, "--junit", str(junit), "--expect", "l1,l2")
    assert r.returncode != 0, f"junit 无 testcase 却 exit 0：stdout={r.stdout!r}"
    assert "0 个用例" in r.stderr and "junit" in r.stderr


def test_cli_pending_ratio_over_limit_fails_end_to_end(tmp_path: Path):
    """E-07：pending 占比超限时，CLI 读真实 thresholds 文件后必须失败并列出条目。"""
    items = {f"g{i}": {"k": {"value": 1.0, "op": "<=", "basis": "测试"}} for i in range(4)}
    for i in range(2):
        items[f"g{i}"]["k"].update(pending="已知问题", expires="2027-06-01", tracking="N-1234")
    thr = _thresholds_toml(tmp_path, items)  # 2/4 = 50% > 15%
    run_dir = tmp_path / "run"
    _write_layer(run_dir, "l1", PASS)
    r = _cli(run_dir, "--thresholds", str(thr))
    assert r.returncode != 0, f"pending 占比 50% 却 exit 0：stdout={r.stdout!r}"
    assert "pending" in r.stderr and "g0.k" in r.stderr and "g1.k" in r.stderr


def test_cli_without_thresholds_reads_the_real_thresholds_toml(tmp_path: Path, monkeypatch):
    """不传 --thresholds 时必须走 `Thresholds.load()` 的默认参数（真实 thresholds.toml），不得注入宽松默认值。"""
    from ptt_e2e import paths
    from ptt_e2e import thresholds as thresholds_mod

    calls: list[tuple] = []
    real_load = thresholds_mod.Thresholds.load

    class _Spy(thresholds_mod.Thresholds):
        @classmethod
        def load(cls, path=paths.THRESHOLDS, today=None):
            calls.append((path, today))
            return real_load(path, today)

    monkeypatch.setattr(aggregate, "Thresholds", _Spy)
    _write_layer(tmp_path, "l1", PASS)
    assert aggregate.main([str(tmp_path), "--expect", "l1"]) == 0
    assert calls == [(paths.THRESHOLDS, None)], f"未传 --thresholds 时没有读真实 thresholds.toml：{calls}"


def test_cli_without_thresholds_reads_the_default_file_and_fails_on_over_limit(tmp_path: Path, monkeypatch,
                                                                              capsys):
    """不传 --thresholds 时，默认路径入口必须真的读文件：把默认入口指向超限 toml，CLI 必须失败并列出条目，
    而不是走任何内置宽松配置（否则改配置/换文件就能悄悄变绿）。"""
    from ptt_e2e import thresholds as thresholds_mod

    items = {f"g{i}": {"k": {"value": 1.0, "op": "<=", "basis": "测试"}} for i in range(4)}
    for i in range(2):
        items[f"g{i}"]["k"].update(pending="已知问题", expires="2027-06-01", tracking="N-1234")
    thr = _thresholds_toml(tmp_path, items)  # 2/4 = 50% > 15%
    real_load = thresholds_mod.Thresholds.load
    seen: list[Path] = []

    def _load(cls, path: Path = thr, today=None):
        seen.append(path)  # 默认入口：未显式传路径时用这里的默认值
        return real_load.__func__(cls, path, today)

    monkeypatch.setattr(thresholds_mod.Thresholds, "load", classmethod(_load))
    _write_layer(tmp_path, "l1", PASS)
    assert aggregate.main([str(tmp_path)]) != 0, "默认阈值文件超限却 exit 0"
    assert seen == [thr], f"未传 --thresholds 时默认入口没有读文件：{seen}"
    err = capsys.readouterr().err
    assert "pending" in err and "g0.k" in err and "g1.k" in err


# ---------------------------------------------------------------- gate（发布门禁）

def _put(runs: Path, name: str, sha: str, cases: list[dict], age_s: float = 0.0) -> None:
    d = runs / name
    d.mkdir()
    p = d / "report.json"
    p.write_text(json.dumps({"git_sha": sha, "cases": cases}))
    t = time.time() - age_s
    os.utime(p, (t, t))


def _all_green(runs: Path, name: str = "ok") -> None:
    _put(runs, name, "S", [
        {"id": "x", "level": "l1", "status": "PASS"},
        {"id": "y", "level": "l2", "status": "PASS"},
        {"id": "z", "level": "l3", "status": "PASS"},
    ])


def test_gate_all_green_passes_without_warnings(tmp_path: Path):
    _all_green(tmp_path)
    st, msgs = gate.evaluate(tmp_path, "S", time.time())
    assert st == "ok"
    assert msgs == ["e2e 门禁通过（同提交最新 L1+L2 通过，24 小时内 L3 通过）"]


def test_gate_single_fail_is_rejected(tmp_path: Path):
    # 坏样本：同一份报告里 L2 有一条 FAIL，其余全绿也不得通过
    _put(tmp_path, "bad", "S", [
        {"id": "x", "level": "l1", "status": "PASS"},
        {"id": "y", "level": "l2", "status": "FAIL"},
        {"id": "z", "level": "l3", "status": "PASS"},
    ])
    st, _ = gate.evaluate(tmp_path, "S", time.time())
    assert st == "fail"


def test_gate_l13_bootstrap_does_not_forgive_failing_l12(tmp_path: Path):
    """引导期只豁免“还没有真实 L3 记录”：同提交的 L1/L2 有 FAIL 仍然必须红。"""
    _put(tmp_path, "bad12", "S", [
        {"id": "x", "level": "l1", "status": "PASS"},
        {"id": "y", "level": "l2", "status": "FAIL"},
    ])
    st, msgs = gate.evaluate(tmp_path, "S", time.time())
    assert st == "fail", msgs


def test_gate_l3_recorded_counts_as_verified(tmp_path: Path):
    """按实际代码：L3 的 RECORDED（标定期/pending）算"已验证过"，不像全 SKIP 那样判未验证。"""
    _put(tmp_path, "rec", "S", [
        {"id": "x", "level": "l1", "status": "PASS"},
        {"id": "y", "level": "l2", "status": "PASS"},
        {"id": "z", "level": "l3", "status": "RECORDED"},
    ])
    assert gate.evaluate(tmp_path, "S", time.time())[0] == "ok"


def test_l12_only_ignores_l3_but_requires_both_levels(tmp_path: Path):
    """`release.sh --l12-only` 的口径：有 L1+L2 且无失败即通过，与 L3 有无无关；缺 L2 必须红。"""
    _put(tmp_path, "ok12", "S", [
        {"id": "x", "level": "l1", "status": "PASS"},
        {"id": "y", "level": "l2", "status": "PASS"},
    ])
    assert gate.l12_ok(tmp_path, "S")[0] is True
    # 坏样本：只有 L1，没有 L2
    _put(tmp_path, "l1only", "T", [{"id": "x", "level": "l1", "status": "PASS"}])
    assert gate.l12_ok(tmp_path, "T")[0] is False
    # 坏样本：同一提交其它 sha 的报告不能充数
    assert gate.l12_ok(tmp_path, "U")[0] is False


def test_gate_ignores_a_failing_l4_report(tmp_path: Path):
    """e2e L4 不进发布门禁：更新的失败 l4 报告不得改变 l1/l2/l3 的结论。

    这是 §6 要求的隔离守卫——把 l4 的失败当成门禁失败，或者让 l12_ok 读到 l4，这条会红。
    """
    now = time.time()
    _put(tmp_path, "green", "S", [
        {"id": "x", "level": "l1", "status": "PASS"},
        {"id": "y", "level": "l2", "status": "PASS"},
        {"id": "z", "level": "l3", "status": "PASS"},
    ], age_s=60)
    _put(tmp_path, "l4-fail", "S", [{"id": "C1", "level": "l4", "status": "FAIL"}], age_s=0)
    st, msgs = gate.evaluate(tmp_path, "S", now)
    assert st == "ok", msgs
    assert gate.l12_ok(tmp_path, "S")[0] is True


def test_gate_with_only_a_failing_l4_report_stays_bootstrap(tmp_path: Path):
    """只有失败 l4、没有任何 l1/l2/l3 时是引导期，不是门禁失败（l4 缺失/失败不得判红）。"""
    _put(tmp_path, "l4-fail", "S", [{"id": "C1", "level": "l4", "status": "FAIL"}])
    st, _ = gate.evaluate(tmp_path, "S", time.time())
    assert st == "bootstrap"


def test_gate_cli_l12_only_exit_code(tmp_path: Path):
    """真实 CLI：--l12-only 通过退出 0、失败退出 1（release.sh 依赖退出码）。"""
    head = subprocess.check_output(["git", "-C", str(E2E_DIR.parents[1]), "rev-parse", "HEAD"], text=True).strip()
    _put(tmp_path, "ok12", head, [
        {"id": "x", "level": "l1", "status": "PASS"},
        {"id": "y", "level": "l2", "status": "PASS"},
    ])
    env = dict(os.environ, PTT_E2E_RUNS=str(tmp_path),
               PYTHONPATH=str(E2E_DIR) + os.pathsep + os.environ.get("PYTHONPATH", ""))
    ok = subprocess.run([sys.executable, "-m", "ptt_e2e.gate", "--l12-only"], env=env,
                        capture_output=True, text=True)
    assert ok.returncode == 0, ok.stderr
    assert "gate=ok" in ok.stdout
    bad = subprocess.run([sys.executable, "-m", "ptt_e2e.gate", "--l12-only"],
                         env=dict(env, PTT_E2E_RUNS=str(tmp_path / "missing")),
                         capture_output=True, text=True)
    assert bad.returncode == 1
    assert "gate=fail" in bad.stdout


def test_gate_cli_l3_only_exit_code(tmp_path: Path):
    """真实 CLI：--l3-only 通过退出 0、缺 L3 退出 1（build-dmg.sh 用它与 L1/L2 分开判）。"""
    with3, only12 = tmp_path / "runs3", tmp_path / "runs12"
    with3.mkdir(); only12.mkdir()
    _put(with3, "with3", "S", [
        {"id": "x", "level": "l1", "status": "PASS"},
        {"id": "z", "level": "l3", "status": "PASS"},
    ])
    # 坏样本：只有 L1/L2，没有 L3 —— 跳过计算证据时这一层仍必须红。
    _put(only12, "only12", "S", [{"id": "x", "level": "l1", "status": "PASS"},
                                 {"id": "y", "level": "l2", "status": "PASS"}])
    env = dict(os.environ, PYTHONPATH=str(E2E_DIR) + os.pathsep + os.environ.get("PYTHONPATH", ""))
    ok = subprocess.run([sys.executable, "-m", "ptt_e2e.gate", "--l3-only"],
                        env=dict(env, PTT_E2E_RUNS=str(with3)), capture_output=True, text=True)
    assert ok.returncode == 0, ok.stderr
    assert "gate=ok" in ok.stdout
    bad = subprocess.run([sys.executable, "-m", "ptt_e2e.gate", "--l3-only"],
                         env=dict(env, PTT_E2E_RUNS=str(only12)), capture_output=True, text=True)
    assert bad.returncode == 1
    assert "gate=fail" in bad.stdout


# ---------------------------------------------------------------- calibration --check（真实 CLI）

def _round(root: Path, name: str, sha: str = "S", status: str = "PASS") -> None:
    d = root / name
    d.mkdir(parents=True, exist_ok=True)
    (d / "report.json").write_text(json.dumps({
        "git_sha": sha,
        "summary": {"pass": 1, "fail": 0, "skip": 0, "recorded": 0, "error": 0},
        "cases": [{"id": "R2", "level": "l3", "status": status, "verdicts": [], "values": {}}],
    }))


def _summary(root: Path) -> Path:
    cal = calibration.collect(root)
    j, _ = calibration.write(cal, root)
    return j


def _check(summary: Path) -> subprocess.CompletedProcess:
    env = dict(os.environ, PYTHONPATH=str(E2E_DIR))
    return subprocess.run(
        [sys.executable, "-m", "ptt_e2e.calibration", "--check", str(summary)],
        capture_output=True, text=True, env=env, cwd=str(E2E_DIR.parent.parent), timeout=60,
    )


def _good_baseline(root: Path) -> Path:
    """合法基线：20 轮、同一 git sha、无失败轮。"""
    for i in range(1, 21):
        _round(root, f"round-{i:02d}")
    return _summary(root)


def test_calibration_check_accepts_a_valid_20_round_baseline(tmp_path: Path):
    good = _good_baseline(tmp_path / "good")
    r = _check(good)
    assert r.returncode == 0, r.stderr
    assert "标定有效" in r.stdout


def test_calibration_check_rejects_too_few_rounds(tmp_path: Path):
    _good_baseline(tmp_path / "good")           # 好样本：同一套断言下 20 轮退出 0
    for i in range(1, 4):
        _round(tmp_path / "bad", f"round-{i:02d}")
    r = _check(_summary(tmp_path / "bad"))
    assert r.returncode == 3, r.stderr         # 坏样本：轮数不足必须退出 3
    assert "20" in r.stderr


def test_calibration_check_rejects_multiple_git_shas(tmp_path: Path):
    _good_baseline(tmp_path / "good")
    for i in range(1, 21):
        _round(tmp_path / "bad", f"round-{i:02d}", sha=("S" if i % 2 else "T"))
    r = _check(_summary(tmp_path / "bad"))
    assert r.returncode == 3, r.stderr
    assert "sha" in r.stderr


def test_calibration_check_rejects_a_failed_round(tmp_path: Path):
    _good_baseline(tmp_path / "good")
    for i in range(1, 21):
        _round(tmp_path / "bad", f"round-{i:02d}", status=("FAIL" if i == 5 else "PASS"))
    r = _check(_summary(tmp_path / "bad"))
    assert r.returncode == 3, r.stderr
    assert "round-05" in r.stderr


def test_calibration_check_rejects_unreadable_summary(tmp_path: Path):
    bad = tmp_path / "summary.json"
    bad.write_text("{ 这不是 JSON")
    r = _check(bad)
    assert r.returncode == 3
    assert "读不出" in r.stderr


# ---------------------------------------------------------------- gate --ci（机械证据门禁）

SHA = "a" * 40


def _l1_report(path: Path, *, sha: str = SHA, statuses=("PASS", "PASS"), levels=None) -> None:
    levels = levels or ["l1"] * len(statuses)
    cases = [{"id": f"l1-case-{i}", "level": levels[i], "status": s} for i, s in enumerate(statuses)]
    path.write_text(json.dumps({"git_sha": sha, "cases": cases}))


def _junit_xml(path: Path, cases: list[tuple[str, str, str]]) -> None:
    body = []
    for classname, name, status in cases:
        inner = {"FAIL": '<failure message="boom"/>', "SKIP": "<skipped/>"}.get(status, "")
        body.append(f'<testcase classname="{classname}" name="{name}">{inner}</testcase>')
    path.write_text('<testsuites><testsuite name="ptt-app">' + "".join(body) + "</testsuite></testsuites>")


def _ci_manifest(path: Path, *, l1_min: int = 1, l2_min: int = 1,
                 req_ci=(), req_rt=()) -> None:
    def arr(items) -> str:  # noqa: ANN001
        return "[" + ", ".join(json.dumps(x) for x in items) + "]"
    path.write_text(f"[l1]\nmin_pass = {l1_min}\n\n[l2]\nmin_pass = {l2_min}\n"
                    f"required_in_ci = {arr(req_ci)}\nrequired_in_realtime = {arr(req_rt)}\n")


def _ci_run(tmp_path: Path, l1: Path, junits: list[tuple[str, Path]], manifest: Path,
            *, sha: str = SHA) -> subprocess.CompletedProcess:
    env = dict(os.environ, PYTHONPATH=str(E2E_DIR))
    args = [sys.executable, "-m", "ptt_e2e.gate", "--ci", "--sha", sha,
            "--run-dir", str(tmp_path / "run"), "--l1-report", str(l1), "--manifest", str(manifest)]
    for band, p in junits:
        args += ["--junit", f"{band}={p}"]
    return subprocess.run(args, capture_output=True, text=True, env=env, timeout=60)


def _good_ci(tmp_path: Path) -> tuple[Path, list[tuple[str, Path]], Path]:
    l1 = tmp_path / "l1.json"
    _l1_report(l1)
    ci = tmp_path / "ci.xml"
    _junit_xml(ci, [("ptt-app::e2e_metrics_parity", "a", "PASS")])
    rt = tmp_path / "realtime.xml"
    _junit_xml(rt, [("ptt-app::e2e_closed_loop", "b", "PASS")])
    manifest = tmp_path / "expectations.toml"
    _ci_manifest(manifest, req_ci=["e2e_metrics_parity"], req_rt=["e2e_closed_loop"])
    return l1, [("ci", ci), ("realtime", rt)], manifest


def test_ci_gate_accepts_complete_evidence_and_writes_report(tmp_path: Path):
    l1, junits, manifest = _good_ci(tmp_path)
    r = _ci_run(tmp_path, l1, junits, manifest)
    assert r.returncode == 0, r.stderr
    assert "gate=pass" in r.stdout
    rep = json.loads((tmp_path / "run" / "report.json").read_text())
    assert rep["git_sha"] == SHA, "门禁必须把 job 传入的 sha 写进报告，不能现场取 HEAD"
    assert {c["level"] for c in rep["cases"]} == {"l1", "l2"}


def test_ci_gate_rejects_sha_mismatch(tmp_path: Path):
    l1, junits, manifest = _good_ci(tmp_path)
    _l1_report(l1, sha="b" * 40)
    r = _ci_run(tmp_path, l1, junits, manifest)
    assert r.returncode == 1
    assert "不一致" in r.stderr
    assert not (tmp_path / "run" / "report.json").exists(), "失败时不得写出一份看似正常的报告"


def test_ci_gate_rejects_failure_or_too_few_l1_cases(tmp_path: Path):
    l1, junits, manifest = _good_ci(tmp_path)
    _l1_report(l1, statuses=("PASS", "FAIL"))
    assert _ci_run(tmp_path, l1, junits, manifest).returncode == 1
    _l1_report(l1, statuses=("PASS",))            # 好样本：1 条 PASS 正好等于下限
    _ci_manifest(manifest, l1_min=1, req_ci=["e2e_metrics_parity"], req_rt=["e2e_closed_loop"])
    assert _ci_run(tmp_path, l1, junits, manifest).returncode == 0
    _ci_manifest(manifest, l1_min=2, req_ci=["e2e_metrics_parity"], req_rt=["e2e_closed_loop"])
    r = _ci_run(tmp_path, l1, junits, manifest)
    assert r.returncode == 1 and "低于清单下限" in r.stderr


def test_ci_gate_rejects_missing_required_realtime_case(tmp_path: Path):
    l1, junits, manifest = _good_ci(tmp_path)
    _ci_manifest(manifest, req_rt=["e2e_wiring_link"])
    r = _ci_run(tmp_path, l1, junits, manifest)
    assert r.returncode == 1
    assert "缺少清单要求" in r.stderr and "e2e_wiring_link" in r.stderr


def test_ci_gate_rejects_required_case_that_did_not_pass(tmp_path: Path):
    """清单要求的是“执行到了”，SKIP 不算：别的用例凑够下限也不能把它掩盖过去。"""
    l1, junits, manifest = _good_ci(tmp_path)
    rt = tmp_path / "realtime.xml"
    _junit_xml(rt, [("ptt-app::e2e_closed_loop", "b", "SKIP"), ("ptt-app::other", "c", "PASS")])
    _ci_manifest(manifest, l2_min=1, req_ci=["e2e_metrics_parity"], req_rt=["e2e_closed_loop"])
    r = _ci_run(tmp_path, l1, [("ci", junits[0][1]), ("realtime", rt)], manifest)
    assert r.returncode == 1
    assert "缺少清单要求" in r.stderr and "e2e_closed_loop" in r.stderr and "SKIP" in r.stderr
    assert not (tmp_path / "run" / "report.json").exists()


def test_ci_gate_rejects_overlapping_junit_groups(tmp_path: Path):
    l1, junits, manifest = _good_ci(tmp_path)
    rt = tmp_path / "realtime.xml"
    _junit_xml(rt, [("ptt-app::e2e_metrics_parity", "a", "PASS")])   # 与 ci 组重复
    r = _ci_run(tmp_path, l1, [("ci", junits[0][1]), ("realtime", rt)], manifest)
    assert r.returncode == 1
    assert "不能重叠" in r.stderr


def test_ci_gate_rejects_mixed_level_in_l1_report(tmp_path: Path):
    l1, junits, manifest = _good_ci(tmp_path)
    _l1_report(l1, levels=("l1", "l2"))
    r = _ci_run(tmp_path, l1, junits, manifest)
    assert r.returncode == 1
    assert "混入了" in r.stderr


def test_ci_gate_rejects_corrupt_or_missing_inputs(tmp_path: Path):
    l1, junits, manifest = _good_ci(tmp_path)
    l1.write_text("{ 这不是 JSON")
    r = _ci_run(tmp_path, l1, junits, manifest)
    assert r.returncode == 1 and "读不出" in r.stderr
    _l1_report(l1)
    missing = tmp_path / "nope.xml"
    r = _ci_run(tmp_path, l1, [("ci", junits[0][1]), ("realtime", missing)], manifest)
    assert r.returncode == 1


@pytest.mark.parametrize("body, expected", [
    # bool 是 int 的子类：true 会被当成 1，让门禁只靠一条 PASS 就通过。
    ("[l1]\nmin_pass = true\n\n[l2]\nmin_pass = 1\n", "正整数"),
    # 小数会被 int() 截断成 1。
    ("[l1]\nmin_pass = 1\n\n[l2]\nmin_pass = 1.9\n", "正整数"),
    # 字符串会被逐字符迭代，每个字符几乎匹配所有用例 ID。
    ('[l1]\nmin_pass = 1\n\n[l2]\nmin_pass = 1\nrequired_in_ci = "e2e_metrics_parity"\n', "字符串数组"),
])
def test_ci_gate_rejects_malformed_manifest(tmp_path: Path, body: str, expected: str):
    l1, junits, _ = _good_ci(tmp_path)
    bad = tmp_path / "bad.toml"
    bad.write_text(body)
    r = _ci_run(tmp_path, l1, junits, bad)
    assert r.returncode == 1 and expected in r.stderr
    assert not (tmp_path / "run" / "report.json").exists()


def test_ci_gate_rejects_case_fields_that_cannot_render(tmp_path: Path):
    """证据字段坏掉时判失败，且不能留下半份“通过”的 report.json。"""
    l1, junits, manifest = _good_ci(tmp_path)
    l1.write_text(json.dumps({"git_sha": SHA, "cases": [
        {"id": "l1-case-0", "level": "l1", "status": "PASS", "duration_s": "bad"},
    ]}))
    r = _ci_run(tmp_path, l1, junits, manifest)
    assert r.returncode == 1 and "无法渲染" in r.stderr
    assert not (tmp_path / "run" / "report.json").exists()
    assert not (tmp_path / "run" / "report.md").exists()


def test_l12_only_newest_corrupt_report_is_not_masked_by_older_pass(tmp_path: Path):
    """E-18：最新报告损坏时，l12_ok 不得退回更旧的通过报告（与 evaluate 同口径）。"""
    head = subprocess.check_output(["git", "-C", str(E2E_DIR.parents[1]), "rev-parse", "HEAD"], text=True).strip()
    _put(tmp_path, "old-pass", head, [
        {"id": "x", "level": "l1", "status": "PASS"},
        {"id": "y", "level": "l2", "status": "PASS"},
    ], age_s=60)
    bad = tmp_path / "zz-broken"
    bad.mkdir()
    p = bad / "report.json"
    p.write_text("{ 这不是 JSON")
    t = time.time() + 5
    os.utime(p, (t, t))
    assert gate.l12_ok(tmp_path, head)[0] is False

