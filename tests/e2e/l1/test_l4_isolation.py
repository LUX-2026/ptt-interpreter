"""L1：e2e L4 入口/报告/预检隔离（纯 Python，不联网、不出声）。

覆盖票 01 的静默接线：层级映射、`aggregate --level l4 --expect l4`、`report.md` 的 L4 节、
`--list` 收录、preflight 五项，以及 L4 缺项不改变 doctor 退出码。
"""

from __future__ import annotations

import datetime as dt
from pathlib import Path

import pytest

from ptt_e2e import aggregate, catalog, env_check, l4, report
from ptt_e2e.thresholds import Thresholds


def _thr() -> Thresholds:
    return Thresholds({"policy": {"record_only_until": "2026-01-01"}}, today=dt.date(2026, 12, 1))


def test_level_for_nodeid_maps_l4_and_keeps_l3_l1():
    assert report.level_for_nodeid("l4/test_skeleton.py::test_x") == "l4"
    assert report.level_for_nodeid("tests/e2e/l4/test_c1.py::test_x") == "l4"
    assert report.level_for_nodeid("l3/test_selftest.py::test_x") == "l3"
    assert report.level_for_nodeid("l1/test_infra.py::test_x") == "l1"


def test_aggregate_accepts_l4_level_and_expect_and_marks_report(tmp_path: Path):
    report.write(report.build([report.CaseResult("L4-skeleton", "l4")], level="l4", started_at=0),
                 tmp_path, stem="report-l4")
    rep = aggregate.aggregate(tmp_path, None, "l4", expect=["l4"], thresholds=_thr())
    assert rep["level"] == "l4"
    assert rep["cases"][0]["level"] == "l4"
    md = (tmp_path / "report.md").read_text()
    assert "## e2e L4" in md and "不影响发布门禁" in md


def test_aggregate_expect_l4_is_not_satisfied_by_other_layers(tmp_path: Path):
    report.write(report.build([report.CaseResult("L1-case", "l1")], level="l1", started_at=0),
                 tmp_path, stem="report-l1")
    with pytest.raises(ValueError, match="l4"):
        aggregate.aggregate(tmp_path, None, "l4", expect=["l4"], thresholds=_thr())


def test_catalog_lists_l4_scenarios_and_level_filter():
    rows = [r for r in catalog.all_scenarios() if r["level"] == "l4"]
    assert any(r["id"] == "L4-skeleton" for r in rows), "tests/e2e/l4 的 scenario 标记没有被 --list 收录"
    only_l4 = catalog.render("l4")
    assert "L4-skeleton" in only_l4
    assert "M3-a" not in only_l4, "--level l4 只应列出 L4 场景"


def test_l4_preflight_reports_the_five_items_without_network(monkeypatch):
    def _no_network(*_a, **_k):  # noqa: ANN001
        raise AssertionError("probe=False 时不得联网")

    monkeypatch.setattr(l4, "probe_magpie", _no_network)
    checks = env_check.check_l4(probe=False)
    assert {c.id for c in checks} == {"l4.adc", "l4.gemini", "l4.magpie",
                                      "l4.dev.blackhole2", "l4.dev.output"}
    assert all(c.status in (env_check.OK, env_check.MISSING, env_check.WARN) for c in checks)
    assert all(c.owner == "info" for c in checks), "L4 缺项只 SKIP，不得把 doctor 判红"


def test_l4_magpie_probe_only_accepts_loopback_and_never_echoes_body():
    def _must_not_run(*_a, **_k):  # noqa: ANN001
        raise AssertionError("非回环地址不得发请求")

    ok, detail = l4.probe_magpie("http://example.com/v1/", opener=_must_not_run)
    assert ok is False and "回环" in detail and "SKIP" in detail

    class _Resp:
        status = 200

        def close(self):  # noqa: ANN201
            pass

    ok, detail = l4.probe_magpie("http://127.0.0.1:3425/v1/", opener=lambda *a, **k: _Resp())
    assert ok is True and "GET http://127.0.0.1:3425/v1/models" in detail


def test_l4_blockers_returns_only_the_needed_missing_items():
    checks = [
        env_check.Check("l4.adc", "ADC", env_check.MISSING, "SKIP", "info", "", ["l4:c1", "l4:c2"]),
        env_check.Check("l4.magpie", "magpie", env_check.WARN, "SKIP", "info", "", ["l4:c3"]),
        env_check.Check("l4.gemini", "Gemini", env_check.OK, "", "info", "", ["l4:c1"]),
    ]
    assert {c.id for c in env_check.l4_blockers(checks, ("l4:c3",))} == {"l4.magpie"}
    assert {c.id for c in env_check.l4_blockers(checks, ("l4:c1",))} == {"l4.adc"}


def test_l4_missing_items_do_not_change_doctor_exit_code():
    checks = [env_check.Check("l4.adc", "ADC", env_check.MISSING, "SKIP：缺 ADC", "info", "gcloud auth ...")]
    assert env_check.doctor_exit_code(checks) == 0
    txt = env_check.render_text(checks)
    assert "e2e L4" in txt and "SKIP：缺 ADC" in txt
