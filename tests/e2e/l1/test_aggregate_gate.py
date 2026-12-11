"""L1：分层报告汇总（含 nextest junit）与发布门禁判定。"""

from __future__ import annotations

import datetime as dt
import json
import os
import time
from pathlib import Path

import pytest

from ptt_e2e import aggregate, gate, report
from ptt_e2e.thresholds import Thresholds


def test_aggregate_merges_layer_reports_and_nextest_junit(tmp_path: Path):
    t = Thresholds.load(today=dt.date(2026, 12, 1))
    c = report.CaseResult("L1-case", "l1")
    c.add(t.judge("m3a.first_audio_latency_ms", 0))
    c.finalize()
    report.write(report.build([c], level="l1", started_at=0), tmp_path, stem="report-l1")
    junit = tmp_path / "j.xml"
    junit.write_text(
        '<testsuites><testsuite name="ptt-app"><testcase name="a" classname="ptt-app::x" time="0.1"/>'
        '<testcase name="b" classname="ptt-app::x" time="0.2"><failure message="boom"/></testcase>'
        '<testcase name="c" classname="ptt-app::x"><skipped/></testcase></testsuite></testsuites>'
    )
    rep = aggregate.aggregate(tmp_path, junit, "all")
    assert rep["summary"] == {"pass": 2, "fail": 1, "skip": 1, "recorded": 0, "error": 0}
    assert {x["level"] for x in rep["cases"]} == {"l1", "l2"}
    assert (tmp_path / "report.json").exists() and (tmp_path / "report.md").exists()
    assert report.exit_code(rep) == 1


def test_aggregate_rejects_missing_expected_layer(tmp_path: Path):
    """E-06：声明跑过某层就必须有该层分报告；pytest 什么都没收集（退出码 5）不能静默变绿。"""
    c = report.CaseResult("L1-case", "l1")
    report.write(report.build([c], level="l1", started_at=0), tmp_path, stem="report-l1")
    with pytest.raises(ValueError, match="l2"):
        aggregate.aggregate(tmp_path, None, "all", expect=["l1", "l2"])


def test_aggregate_accepts_all_expected_layers(tmp_path: Path, capsys):
    for lvl in ("l1", "l2", "l3"):
        report.write(report.build([report.CaseResult(f"{lvl}-case", lvl)], level=lvl, started_at=0),
                     tmp_path, stem=f"report-{lvl}")
    rep = aggregate.aggregate(tmp_path, None, "all", expect=["l1", "l2", "l3"])
    assert rep["summary"]["pass"] == 3


def _put(runs: Path, name: str, sha: str, cases: list[dict], age_s: float = 0.0) -> None:
    d = runs / name
    d.mkdir()
    p = d / "report.json"
    p.write_text(json.dumps({"git_sha": sha, "cases": cases}))
    t = time.time() - age_s
    os.utime(p, (t, t))


def test_gate_requires_same_sha_l1_l2_and_fresh_l3(tmp_path: Path):
    now = time.time()
    assert gate.evaluate(tmp_path, "S", now)[0] == "bootstrap"  # 从未有过 L3：引导期
    _put(tmp_path, "a", "S", [{"id": "x", "level": "l1", "status": "PASS"}, {"id": "y", "level": "l2", "status": "PASS"}])
    assert gate.evaluate(tmp_path, "S", now)[0] == "bootstrap"
    # 有过真实 L3：缺新鲜 L3 → fail；全 SKIP 不算；补上 RECORDED/PASS → ok；提交变了 → L1+L2 证据作废
    _put(tmp_path, "b", "OLD", [{"id": "m", "level": "l3", "status": "PASS"}], age_s=30 * 3600)
    st, msgs = gate.evaluate(tmp_path, "S", now)
    assert st == "fail" and any("24 小时" in m for m in msgs)
    _put(tmp_path, "c", "S", [{"id": "m", "level": "l3", "status": "SKIP"}])
    assert gate.evaluate(tmp_path, "S", now)[0] == "fail"
    _put(tmp_path, "d", "S", [{"id": "m", "level": "l3", "status": "RECORDED"}])
    assert gate.evaluate(tmp_path, "S", now)[0] == "ok"
    assert gate.evaluate(tmp_path, "OTHER-SHA", now)[0] == "fail"


def test_gate_fails_when_l1_or_l2_has_a_failure(tmp_path: Path):
    now = time.time()
    _put(tmp_path, "a", "S", [{"id": "x", "level": "l1", "status": "PASS"}, {"id": "y", "level": "l2", "status": "FAIL"},
                              {"id": "m", "level": "l3", "status": "PASS"}])
    st, msgs = gate.evaluate(tmp_path, "S", now)
    assert st == "fail" and any("L1+L2" in m for m in msgs)


def test_gate_newest_corrupt_report_is_explicit_failure(tmp_path: Path):
    """E-18：损坏的 report.json 不得静默跳过、退回旧报告判绿。"""
    now = time.time()
    _put(tmp_path, "a", "S", [{"id": "x", "level": "l1", "status": "PASS"},
                              {"id": "y", "level": "l2", "status": "PASS"},
                              {"id": "m", "level": "l3", "status": "PASS"}])
    bad = tmp_path / "zz-broken"
    bad.mkdir()
    p = bad / "report.json"
    p.write_text("{ 这不是 JSON")
    t = time.time() + 5  # 确保它是“最新”的一份
    os.utime(p, (t, t))
    st, msgs = gate.evaluate(tmp_path, "S", now)
    assert st == "fail" and any("损坏" in m for m in msgs)


def test_gate_uses_newest_same_sha_report(tmp_path: Path):
    """E-18：同一 sha 只认最新一份；更新的失败报告不能被更旧的通过报告盖住。"""
    now = time.time()
    _put(tmp_path, "a-pass", "S", [{"id": "x", "level": "l1", "status": "PASS"},
                                   {"id": "y", "level": "l2", "status": "PASS"},
                                   {"id": "m", "level": "l3", "status": "PASS"}], age_s=60)
    _put(tmp_path, "b-fail", "S", [{"id": "x", "level": "l1", "status": "FAIL"}], age_s=0)
    st, msgs = gate.evaluate(tmp_path, "S", now)
    assert st == "fail" and any("L1+L2" in m for m in msgs)


def test_gate_ignores_old_different_sha_failure_for_newest_rule(tmp_path: Path):
    """最新同 sha 报告通过时不受其它 sha 的旧报告影响（只对同一 sha 取最新）。"""
    now = time.time()
    _put(tmp_path, "a-old", "OLD", [{"id": "x", "level": "l1", "status": "FAIL"}], age_s=120)
    _put(tmp_path, "b-pass", "S", [{"id": "x", "level": "l1", "status": "PASS"},
                                   {"id": "y", "level": "l2", "status": "PASS"},
                                   {"id": "m", "level": "l3", "status": "PASS"}])
    assert gate.evaluate(tmp_path, "S", now)[0] == "ok"


def _junit(path: Path, cases: list[tuple[str, str, str]]) -> None:
    body = []
    for classname, name, status in cases:
        inner = {"FAIL": '<failure message="boom"/>', "SKIP": "<skipped/>"}.get(status, "")
        body.append(f'<testcase classname="{classname}" name="{name}">{inner}</testcase>')
    path.write_text('<testsuites><testsuite name="ptt-app">' + "".join(body) + "</testsuite></testsuites>")


def test_aggregate_merges_two_junit_groups(tmp_path: Path):
    """CI 的 ci/realtime 两个 profile 各出一份 junit，汇总时必须两份都算进来。"""
    report.write(report.build([report.CaseResult("L1-case", "l1")], level="l1", started_at=0),
                 tmp_path, stem="report-l1")
    ci = tmp_path / "ci.xml"
    _junit(ci, [("ptt-app", "a", "PASS")])
    rt = tmp_path / "realtime.xml"
    _junit(rt, [("ptt-app::e2e_closed_loop", "b", "PASS")])
    rep = aggregate.aggregate(tmp_path, [ci, rt], "all", expect=["l1", "l2"])
    assert rep["summary"]["pass"] == 3
    assert {c["level"] for c in rep["cases"]} == {"l1", "l2"}


def test_aggregate_rejects_overlapping_junit_groups(tmp_path: Path):
    """同一用例出现在两份 junit 里 = 被算了两遍，汇总必须拒绝而不是相加。"""
    report.write(report.build([report.CaseResult("L1-case", "l1")], level="l1", started_at=0),
                 tmp_path, stem="report-l1")
    a = tmp_path / "ci.xml"
    _junit(a, [("ptt-app", "same", "PASS")])
    b = tmp_path / "realtime.xml"
    _junit(b, [("ptt-app", "same", "PASS")])
    with pytest.raises(ValueError, match="不能重叠"):
        aggregate.aggregate(tmp_path, [a, b], "all", expect=["l1", "l2"])
